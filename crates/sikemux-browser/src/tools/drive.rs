//! Host-side sandboxed JS orchestration (`browser_drive`).
//!
//! Runs an agent-supplied async script in an isolated QuickJS runtime with strict
//! timeout and memory limits. Every browser action routes strictly through Sikemux's
//! `tools::run` primitives so `person::leave_be` and trusted OS input still apply.
//! OS input are enforced with zero duplicated security logic.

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

use super::*;

pub(super) const DEFAULT_DRIVE_TIMEOUT_MS: u64 = 45_000;
const DRIVE_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const DRIVE_STACK_LIMIT: usize = 512 * 1024;
const MAX_DRIVE_STEPS: usize = 200;

/// JS SDK exposed as the `browser` global inside `browser_drive`.
/// Pure JS only — no filesystem, network, env, or DOM globals exist in this runtime.
const DRIVE_SDK_JS: &str = r##"
(() => {
    const encodeForm = (s) =>
        encodeURIComponent(String(s))
            .replace(/%20/g, "+")
            .replace(/[!'()~]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
    const decodeForm = (s) => {
        try { return decodeURIComponent(String(s).replace(/\+/g, " ")); }
        catch { return String(s).replace(/\+/g, " "); }
    };

    class URLSearchParams {
        constructor(init, onChange) {
            this._pairs = [];
            this._onChange = typeof onChange === "function" ? onChange : null;
            if (init == null) return;
            if (init instanceof URLSearchParams) {
                for (const [k, v] of init._pairs) this._pairs.push([k, v]);
            } else if (typeof init === "string") {
                const raw = init.startsWith("?") ? init.slice(1) : init;
                if (raw) {
                    for (const part of raw.split("&")) {
                        if (!part) continue;
                        const eq = part.indexOf("=");
                        if (eq < 0) this._pairs.push([decodeForm(part), ""]);
                        else this._pairs.push([decodeForm(part.slice(0, eq)), decodeForm(part.slice(eq + 1))]);
                    }
                }
            } else if (Array.isArray(init) || (typeof init === "object" && typeof init[Symbol.iterator] === "function")) {
                for (const entry of init) {
                    if (!entry || entry.length !== 2) throw new TypeError("URLSearchParams sequence entries must have 2 elements");
                    this._pairs.push([String(entry[0]), String(entry[1])]);
                }
            } else if (typeof init === "object") {
                for (const [k, v] of Object.entries(init)) {
                    this._pairs.push([String(k), String(v)]);
                }
            }
        }
        _notify() {
            if (this._onChange) this._onChange(this.toString());
        }
        get size() { return this._pairs.length; }
        append(name, value) {
            this._pairs.push([String(name), String(value)]);
            this._notify();
        }
        delete(name, value) {
            const key = String(name);
            const hasVal = value !== undefined;
            const val = hasVal ? String(value) : "";
            this._pairs = this._pairs.filter(([k, v]) => k !== key || (hasVal && v !== val));
            this._notify();
        }
        get(name) {
            const key = String(name);
            const pair = this._pairs.find(([k]) => k === key);
            return pair ? pair[1] : null;
        }
        getAll(name) {
            const key = String(name);
            return this._pairs.filter(([k]) => k === key).map(([, v]) => v);
        }
        has(name, value) {
            const key = String(name);
            const hasVal = value !== undefined;
            const val = hasVal ? String(value) : "";
            return this._pairs.some(([k, v]) => k === key && (!hasVal || v === val));
        }
        set(name, value) {
            const key = String(name);
            const val = String(value);
            let replaced = false;
            const next = [];
            for (const pair of this._pairs) {
                if (pair[0] === key) {
                    if (!replaced) {
                        next.push([key, val]);
                        replaced = true;
                    }
                } else {
                    next.push(pair);
                }
            }
            if (!replaced) next.push([key, val]);
            this._pairs = next;
            this._notify();
        }
        sort() {
            this._pairs.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
            this._notify();
        }
        *entries() { for (const [k, v] of this._pairs) yield [k, v]; }
        *keys() { for (const [k] of this._pairs) yield k; }
        *values() { for (const [, v] of this._pairs) yield v; }
        forEach(cb, thisArg) {
            for (const [k, v] of this._pairs) cb.call(thisArg, v, k, this);
        }
        [Symbol.iterator]() { return this.entries(); }
        toString() {
            return this._pairs.map(([k, v]) => `${encodeForm(k)}=${encodeForm(v)}`).join("&");
        }
    }

    const parseUrlParts = (input, base) => {
        const raw = __sikemuxParseUrl(String(input), base === undefined ? null : String(base));
        const env = JSON.parse(raw);
        if (env.error !== undefined) throw new TypeError(env.error);
        return env.ok;
    };

    const rebuildUrl = (parts) => {
        let auth = "";
        if (parts.username || parts.password) {
            auth = parts.username + (parts.password ? `:${parts.password}` : "") + "@";
        }
        const authority = parts.host || auth ? `//${auth}${parts.host}` : "";
        return `${parts.protocol}${authority}${parts.pathname}${parts.search}${parts.hash}`;
    };

    class URL {
        constructor(input, base) {
            this._parts = parseUrlParts(input, base);
            this._params = new URLSearchParams(this._parts.search, (qs) => {
                this._parts.search = qs ? `?${qs}` : "";
                this._parts = parseUrlParts(rebuildUrl(this._parts));
            });
        }
        static canParse(input, base) {
            try { parseUrlParts(input, base); return true; } catch { return false; }
        }
        static parse(input, base) {
            try { return new URL(input, base); } catch { return null; }
        }
        _syncParams() {
            const next = new URLSearchParams(this._parts.search);
            this._params._pairs = next._pairs;
        }
        _update(patch) {
            const candidate = { ...this._parts, ...patch };
            try {
                this._parts = parseUrlParts(rebuildUrl(candidate));
                this._syncParams();
            } catch {}
        }
        get href() { return this._parts.href; }
        set href(v) {
            this._parts = parseUrlParts(v);
            this._syncParams();
        }
        get origin() { return this._parts.origin; }
        get protocol() { return this._parts.protocol; }
        set protocol(v) {
            const s = String(v).trim();
            if (!s) return;
            this._update({ protocol: s.endsWith(":") ? s : `${s}:` });
        }
        get username() { return this._parts.username; }
        set username(v) { this._update({ username: encodeURIComponent(String(v)) }); }
        get password() { return this._parts.password; }
        set password(v) { this._update({ password: encodeURIComponent(String(v)) }); }
        get host() { return this._parts.host; }
        set host(v) { this._update({ host: String(v) }); }
        get hostname() { return this._parts.hostname; }
        set hostname(v) {
            const h = String(v);
            this._update({ host: this._parts.port ? `${h}:${this._parts.port}` : h });
        }
        get port() { return this._parts.port; }
        set port(v) {
            const p = String(v).trim();
            this._update({ host: p ? `${this._parts.hostname}:${p}` : this._parts.hostname });
        }
        get pathname() { return this._parts.pathname; }
        set pathname(v) {
            const p = String(v);
            this._update({ pathname: p.startsWith("/") ? p : `/${p}` });
        }
        get search() { return this._parts.search; }
        set search(v) {
            const s = String(v);
            this._update({ search: !s || s === "?" ? "" : (s.startsWith("?") ? s : `?${s}`) });
        }
        get searchParams() { return this._params; }
        get hash() { return this._parts.hash; }
        set hash(v) {
            const s = String(v);
            this._update({ hash: !s || s === "#" ? "" : (s.startsWith("#") ? s : `#${s}`) });
        }
        toString() { return this._parts.href; }
        toJSON() { return this._parts.href; }
    }

    globalThis.URL = URL;
    globalThis.URLSearchParams = URLSearchParams;

    let __nextTimerId = 1;
    const __activeTimers = new Set();
    const MAX_TIMERS = 64;
    globalThis.setTimeout = (fn, ms, ...args) => {
        if (typeof fn !== "function") {
            throw new TypeError("setTimeout callback must be a function");
        }
        if (__activeTimers.size >= MAX_TIMERS) {
            throw new RangeError(`at most ${MAX_TIMERS} active timers allowed in browser_drive`);
        }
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
        if (__activeTimers.delete(id)) {
            __sikemuxCancelTimer(id);
        }
    };

    const isAbortError = (msg) =>
        typeof msg === "string" && (
            msg.includes("[human_takeover]") ||
            msg.includes("the person typed in this tab") ||
            msg.startsWith("Waits for the person") ||
            msg.startsWith("Held for the person") ||
            msg.startsWith("The person declined") ||
            msg.includes("vault approval was cancelled") ||
            msg.includes("Vault blind-fill is unavailable") ||
            msg.includes("Vault blind-upload is unavailable") ||
            msg.includes("Blocked by Vault") ||
            msg.includes("Blocked by external A2A ChatTaint") ||
            msg.includes("Write-Promotion Gate")
        );
    const normalizeTarget = (arg, opts) => {
        if (typeof arg === "number") return { index: arg, ...(opts || {}) };
        if (typeof arg === "string") return { text: arg, ...(opts || {}) };
        return { ...(arg || {}), ...(opts || {}) };
    };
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
            if (optional && !isAbortError(msg)) {
                return { skipped: true, error: msg };
            }
            throw err;
        }
    };

    const parseTypeParams = (name, first, second, third) => {
        const sig = `tab.${name}(target, text, opts?) or tab.${name}({ field|selector|index?, text, replace?, submit? })`;
        if (first === undefined) {
            throw new Error(`tab.${name} requires text: ${sig}`);
        }
        let p;
        const isScalarText = (v) => typeof v === "string" || typeof v === "number";
        if (typeof first === "object" && first !== null) {
            if (isScalarText(second)) {
                p = { ...first, text: String(second), ...(third || {}) };
            } else if (typeof second === "object" && second !== null) {
                p = { ...first, ...second };
            } else {
                p = { ...first };
            }
        } else if (typeof first === "number") {
            if (isScalarText(second)) {
                p = { index: first, text: String(second), ...(third || {}) };
            } else if (typeof second === "object" && second !== null) {
                p = { index: first, ...second };
            } else {
                throw new Error(`tab.${name} requires text: ${sig}`);
            }
        } else if (typeof first === "string") {
            if (isScalarText(second)) {
                p = { field: first, text: String(second), ...(third || {}) };
            } else if (typeof second === "object" && second !== null && second.text !== undefined) {
                p = { field: first, ...second };
            } else if (typeof second === "object" && second !== null && second.value !== undefined) {
                throw new Error(`tab.${name} requires text (use "text", not "value"): ${sig}`);
            } else {
                p = { text: first, ...(typeof second === "object" && second !== null ? second : {}) };
            }
        } else {
            throw new Error(`tab.${name} requires text: ${sig}`);
        }
        if (typeof p.text === "number") p.text = String(p.text);
        if (typeof p.text !== "string") {
            const valueHint = p.value !== undefined ? ' (use "text", not "value")' : "";
            throw new Error(`tab.${name} requires text${valueHint}: ${sig}`);
        }
        return p;
    };

    const serializeEvalFn = (fn, args) => {
        const src = Function.prototype.toString.call(fn);
        if (/\{\s*\[native code\]\s*\}\s*$/.test(src)) {
            throw new Error("tab.eval cannot serialize a native function; pass a JS function or string");
        }
        const serializedArgs = args.map((v) => {
            if (v === undefined) return "undefined";
            const encoded = JSON.stringify(v);
            return encoded === undefined ? "undefined" : encoded;
        });
        return `(\n${src}\n)(${serializedArgs.join(", ")})`;
    };

    const TAB_METHODS = "goto, click, hover, type, fill, select, upload, dialog, download, press, scroll, wait, state, find, eval, screenshot, console, network, viewport, close";
    const TAB_HINTS = {
        navigate: "use tab.goto(url, opts?)",
        go: "use tab.goto(url, opts?) or tab.goto({ go: 'back'|'forward'|'reload' })",
        back: "use tab.goto({ go: 'back' })",
        forward: "use tab.goto({ go: 'forward' })",
        reload: "use tab.goto({ go: 'reload' })",
        evaluate: "use tab.eval(fnOrScript, ...argsOrOpts)",
        waitFor: "use tab.wait(arg)",
        querySelector: 'use tab.eval(() => document.querySelector(...)) or tab.find(query)',
        setValue: "use tab.fill(target, text, opts?)",
    };

    const makeTab = (initialId, initialMeta) => {
        let currentId = initialId || null;
        let currentUrl = (initialMeta && initialMeta.url) || "";
        let currentTitle = (initialMeta && initialMeta.title) || "";
        let currentProfile = (initialMeta && initialMeta.profile) || null;

        const callOnTab = async (method, params) => {
            const payload = { ...(params || {}) };
            if (currentId && payload.tabId === undefined) payload.tabId = currentId;
            const res = await invoke(method, payload);
            if (res && typeof res === "object") {
                if (typeof res.tabId === "string" && res.tabId) currentId = res.tabId;
                if (typeof res.url === "string") currentUrl = res.url;
                if (typeof res.title === "string") currentTitle = res.title;
                if (typeof res.profile === "string" && res.profile) currentProfile = res.profile;
            }
            return res;
        };

        const api = {
            get id() { return currentId; },
            get url() { return currentUrl; },
            get title() { return currentTitle; },
            get profile() { return currentProfile; },
            goto(urlOrOpts, opts) {
                const p = typeof urlOrOpts === "string" ? { url: urlOrOpts, ...(opts || {}) } : { ...(urlOrOpts || {}) };
                if (typeof p.url !== "string" && typeof p.go !== "string") {
                    throw new Error('tab.goto requires url or go: tab.goto(url, opts?) or tab.goto({ url|go, waitFor? })');
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.navigate", p);
            },
            click(target, opts) {
                const p = normalizeTarget(target, opts);
                if (p.index === undefined && p.text === undefined && p.selector === undefined && (p.x === undefined || p.y === undefined)) {
                    throw new Error('tab.click requires a target: tab.click(target, opts?) where target is index, text, CSS selector, or { selector|text|index|x,y }');
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.click", p);
            },
            hover(target, opts) {
                const p = normalizeTarget(target, opts);
                if (p.index === undefined && p.text === undefined && p.selector === undefined && (p.x === undefined || p.y === undefined)) {
                    throw new Error('tab.hover requires a target: tab.hover(target, opts?) where target is index, text, CSS selector, or { selector|text|index|x,y }');
                }
                p.hover = true;
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.click", p);
            },
            type(first, second, third) {
                const p = parseTypeParams("type", first, second, third);
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.type", p);
            },
            fill(first, second, third) {
                const p = parseTypeParams("fill", first, second, third);
                if (p.replace === undefined) p.replace = true;
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.type", p);
            },
            select(target, value, opts) {
                let p;
                if (typeof target === "object" && target !== null && value === undefined) {
                    p = { ...target };
                } else if (typeof target === "number") {
                    p = { index: target, value, ...(opts || {}) };
                } else if (typeof target === "string") {
                    p = { field: target, value, ...(opts || {}) };
                } else {
                    p = { ...(target || {}), value, ...(opts || {}) };
                }
                if (p.value === undefined) {
                    throw new Error('tab.select requires target and value: tab.select(target, value, opts?) or tab.select({ field|selector|index, value })');
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.select", p);
            },
            upload(target, files, opts) {
                const toPaths = (val) => Array.isArray(val) ? val.map(String) : [String(val)];
                let p;
                if (files === undefined) {
                    if (Array.isArray(target) || typeof target === "string") {
                        p = { paths: toPaths(target) };
                    } else {
                        p = { ...(target || {}) };
                        if (p.files !== undefined && p.paths === undefined) {
                            p.paths = toPaths(p.files);
                            delete p.files;
                        }
                    }
                } else if (target == null) {
                    p = { paths: toPaths(files), ...(opts || {}) };
                } else if (typeof target === "number") {
                    p = { index: target, paths: toPaths(files), ...(opts || {}) };
                } else if (typeof target === "string") {
                    p = { selector: target, paths: toPaths(files), ...(opts || {}) };
                } else {
                    p = { ...target, paths: toPaths(files), ...(opts || {}) };
                }
                if (!Array.isArray(p.paths) || p.paths.length === 0) {
                    throw new Error('tab.upload requires files: tab.upload(target, files, opts?) or tab.upload(files)');
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.upload", p);
            },
            dialog(action, text, opts) {
                let p;
                if (typeof action === "object" && action !== null) {
                    p = { ...action };
                } else {
                    const accept =
                        action === true ||
                        action === "accept" ||
                        action === "ok";
                    const dismiss =
                        action === false ||
                        action === "dismiss" ||
                        action === "cancel";
                    if (!accept && !dismiss) {
                        throw new Error('tab.dialog requires action: tab.dialog("accept"|"dismiss", text?)');
                    }
                    p = { accept };
                    if (typeof text === "string") p.text = text;
                    else if (typeof text === "object" && text !== null) Object.assign(p, text);
                    if (opts && typeof opts === "object") Object.assign(p, opts);
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.dialog", p);
            },
            download(url, opts) {
                const p = typeof url === "string" ? { url, ...(opts || {}) } : { ...(url || {}) };
                if (typeof p.url !== "string" || !p.url) {
                    throw new Error('tab.download requires url: tab.download(url, opts?) or tab.download({ url, filename? })');
                }
                return callOnTab("browser.download", p);
            },
            press(key, opts) {
                const p = typeof key === "object" && key !== null ? { ...key, ...(opts || {}) } : { key, ...(opts || {}) };
                if (typeof p.key !== "string" || !p.key) {
                    throw new Error('tab.press requires key: tab.press(key, opts?) or tab.press({ key })');
                }
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.press", p);
            },
            scroll(arg) {
                let p;
                if (typeof arg === "number") p = { deltaY: arg };
                else if (arg === "top" || arg === "bottom") p = { to: arg };
                else p = { ...(arg || {}) };
                return callOnTab("browser.scroll", p);
            },
            wait(arg) {
                let p;
                if (typeof arg === "number") p = { ms: arg };
                else if (typeof arg === "string") p = { text: arg };
                else p = { ...(arg || {}) };
                if (p.report === undefined) p.report = "outcome";
                return callOnTab("browser.wait", p);
            },
            state(arg) {
                const p = typeof arg === "string" ? { selector: arg } : { ...(arg || {}) };
                return callOnTab("browser.state", p);
            },
            find(query, role) {
                const p = typeof query === "object" && query !== null ? { ...query } : { query, ...(role ? { role } : {}) };
                if (typeof p.query !== "string" || !p.query) {
                    throw new Error('tab.find requires query: tab.find(query, role?) or tab.find({ query, role? })');
                }
                return callOnTab("browser.find", p);
            },
            async eval(script, ...rest) {
                const sig = "tab.eval(() => ...) or tab.eval(script, opts?) or tab.eval({ script, timeoutMs? })";
                let p;
                if (typeof script === "function") {
                    const arity = script.length;
                    const fnArgs = arity > 0 ? rest.slice(0, arity) : [];
                    const opts = rest[arity];
                    p = {
                        ...(typeof opts === "object" && opts !== null ? opts : {}),
                        script: serializeEvalFn(script, fnArgs),
                    };
                } else if (typeof script === "string") {
                    const opts = rest[0];
                    p = { script, ...(typeof opts === "object" && opts !== null ? opts : {}) };
                } else if (typeof script === "object" && script !== null) {
                    const opts = rest[0];
                    p = { ...script, ...(typeof opts === "object" && opts !== null ? opts : {}) };
                    if (typeof p.script === "function") {
                        const fnArgs =
                            p.args !== undefined
                                ? Array.isArray(p.args)
                                    ? p.args
                                    : [p.args]
                                : p.arg !== undefined
                                  ? [p.arg]
                                  : [];
                        delete p.arg;
                        delete p.args;
                        p.script = serializeEvalFn(p.script, fnArgs);
                    }
                } else {
                    throw new Error(`tab.eval requires a JS function or string: ${sig}`);
                }
                if (typeof p.script !== "string" || !p.script.trim()) {
                    throw new Error(`tab.eval requires a JS function or string: ${sig}`);
                }
                const res = await callOnTab("browser.evaluate", p);
                if (res && typeof res === "object") {
                    if (res.skipped === true) return res;
                    if ("result" in res) return res.result;
                }
                return res;
            },
            screenshot(arg, opts) {
                const p = typeof arg === "string" ? { path: arg, ...(opts || {}) } : { ...(arg || {}) };
                return callOnTab("browser.screenshot", p);
            },
            console(opts) {
                return callOnTab("browser.console", opts || {});
            },
            network(opts) {
                return callOnTab("browser.network", opts || {});
            },
            viewport(arg) {
                const p = typeof arg === "string" ? { preset: arg } : { ...(arg || {}) };
                return callOnTab("browser.viewport", p);
            },
            close() {
                return callOnTab("browser.tab.close", {});
            },
        };

        return new Proxy(api, {
            get(target, prop, receiver) {
                if (typeof prop === "symbol" || prop in target || prop === "then" || prop === "toJSON") {
                    return Reflect.get(target, prop, receiver);
                }
                const hint = TAB_HINTS[prop] ? ` (${TAB_HINTS[prop]})` : "";
                return () => {
                    throw new TypeError(`tab.${prop} is not a method${hint}. Valid tab methods: ${TAB_METHODS}`);
                };
            },
        });
    };

    const browserApi = Object.freeze({
        tabs() {
            return JSON.parse(__sikemuxTabs());
        },
        profiles() {
            return JSON.parse(__sikemuxProfiles());
        },
        async open(url, opts) {
            const p = typeof url === "string"
                ? { url, newTab: true, ...(opts || {}) }
                : { newTab: true, ...(url || {}), ...(opts || {}) };
            if (typeof p.url !== "string" || !p.url) {
                throw new Error('browser.open requires url: browser.open(url, opts?) or browser.open({ url, profile?, background?, waitFor? })');
            }
            if (p.report === undefined) p.report = "outcome";
            const res = await invoke("browser.navigate", p);
            return makeTab(res && res.tabId, res);
        },
        tab(id) {
            return makeTab(id || null, null);
        },
    });

    globalThis.browser = new Proxy(browserApi, {
        get(target, prop, receiver) {
            if (typeof prop === "symbol" || prop in target || prop === "then" || prop === "toJSON") {
                return Reflect.get(target, prop, receiver);
            }
            return () => {
                throw new TypeError(`browser.${prop} is not a method. Valid browser methods: tabs(), profiles(), open(url, opts?), tab(id?)`);
            };
        },
    });

    globalThis.sleep = (ms) => __sikemuxSleep(Math.max(0, Number(ms) || 0));
})();
"##;

/// Methods `browser_drive` is allowed to invoke through the gated host dispatcher.
const ALLOWED_DRIVE_METHODS: &[&str] = &[
    "browser.navigate",
    "browser.state",
    "browser.find",
    "browser.click",
    "browser.type",
    "browser.select",
    "browser.press",
    "browser.drag",
    "browser.upload",
    "browser.dialog",
    "browser.download",
    "browser.viewport",
    "browser.scroll",
    "browser.evaluate",
    "browser.network",
    "browser.console",
    "browser.screenshot",
    "browser.annotate",
    "browser.wait",
    "browser.tab.close",
];

pub(crate) trait DriveBackend {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>>;

    fn tabs(&self) -> Value;

    fn profiles(&self) -> Value {
        json!([])
    }

    fn check_navigate(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }

    fn record_outcome(&self, _method: &str, _nav_url: Option<&str>, _outcome: &Value) {}
}

#[derive(Clone, Debug, Default)]
struct DriveTaint {
    read_private: bool,
    allowed_origins: Vec<String>,
    saw_untrusted_in_drive: bool,
    new_clean_origins: Vec<String>,
}

impl DriveTaint {
    fn from_param(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let strings = |key: &str| -> Vec<String> {
            map.get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Self {
            read_private: map
                .get("readPrivate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            allowed_origins: strings("allowedOrigins"),
            saw_untrusted_in_drive: false,
            new_clean_origins: Vec::new(),
        })
    }

    fn check_navigate(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }

    fn record_clean_origin(&mut self, url: &str) {
        let Some(origin) = drive_external_origin(url) else {
            return;
        };
        if !self.allowed_origins.iter().any(|o| o == &origin) {
            self.allowed_origins.push(origin.clone());
        }
        if !self.new_clean_origins.iter().any(|o| o == &origin) {
            self.new_clean_origins.push(origin);
        }
    }

    fn mark_untrusted(&mut self, _source: &str) {}
}

fn is_drive_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.ends_with(".localhost")
}

fn is_drive_local_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(is_drive_local_host)
}

fn drive_external_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    if is_drive_local_host(host) {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (origin != "null").then_some(origin)
}

fn is_standalone_vault_ref(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.len() <= "vault:vlt_".len() {
        return false;
    }
    let Some(prefix) = trimmed.get(.."vault:vlt_".len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("vault:vlt_") {
        return false;
    }
    let rest = trimmed.get("vault:vlt_".len()..).unwrap_or_default();
    !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn decode_percent_simple(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex(hi), hex(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn string_contains_vault_ref(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("vault:vlt_") {
        return true;
    }
    if lower.contains('%') {
        let mut cur = raw.to_owned();
        for _ in 0..4 {
            let next = decode_percent_simple(&cur);
            if next == cur {
                break;
            }
            if next.to_ascii_lowercase().contains("vault:vlt_") {
                return true;
            }
            cur = next;
        }
    }
    false
}

fn value_contains_vault_ref(value: &Value) -> bool {
    match value {
        Value::String(s) => string_contains_vault_ref(s),
        Value::Array(arr) => arr.iter().any(value_contains_vault_ref),
        Value::Object(map) => map.values().any(value_contains_vault_ref),
        _ => false,
    }
}

/// Enforces that `vault:vlt_...` blind-fill references inside `browser.drive` are ONLY accepted
/// as standalone values in `tab.fill` (`browser.type` with `replace: true`, `text` field) or
/// `tab.upload` (`browser.upload`, `paths` array), blocking dynamic JS concatenation into
/// `tab.goto`, `tab.eval`, `tab.wait`, or any other tool call.
fn check_drive_vault_ref_boundary(method: &str, params: &Value) -> Result<(), String> {
    if !value_contains_vault_ref(params) {
        return Ok(());
    }
    match method {
        "browser.type" => {
            let is_fill = params.get("replace").and_then(Value::as_bool) == Some(true);
            let Some(map) = params.as_object() else {
                return Err(
                    "Blocked by Vault secret exfiltration guard: invalid `browser.type` payload."
                        .into(),
                );
            };
            if !is_fill {
                return Err(
                    "Blocked by Vault secret exfiltration guard: `vault:vlt_...` blind-fill references are only allowed in `tab.fill` and `tab.upload`."
                        .into(),
                );
            }
            for (key, val) in map {
                if key == "text" {
                    let ok = val.as_str().is_some_and(is_standalone_vault_ref);
                    if !ok {
                        return Err(
                            "Blocked by Vault secret exfiltration guard: `vault:vlt_...` references in `tab.fill` must be standalone without concatenation."
                                .into(),
                        );
                    }
                } else if value_contains_vault_ref(val) {
                    return Err(
                        "Blocked by Vault secret exfiltration guard: `vault:vlt_...` references are only allowed in the `text` argument of `tab.fill`."
                            .into(),
                    );
                }
            }
            Ok(())
        }
        "browser.upload" => {
            let Some(map) = params.as_object() else {
                return Err(
                    "Blocked by Vault secret exfiltration guard: invalid `browser.upload` payload."
                        .into(),
                );
            };
            for (key, val) in map {
                if key == "paths" {
                    let ok = val.as_array().is_some_and(|arr| {
                        arr.iter().all(|item| {
                            !value_contains_vault_ref(item)
                                || item.as_str().is_some_and(is_standalone_vault_ref)
                        })
                    });
                    if !ok {
                        return Err(
                            "Blocked by Vault secret exfiltration guard: `vault:vlt_...` references in `tab.upload` must be standalone path entries."
                                .into(),
                        );
                    }
                } else if value_contains_vault_ref(val) {
                    return Err(
                        "Blocked by Vault secret exfiltration guard: `vault:vlt_...` references are only allowed in the `paths` argument of `tab.upload`."
                            .into(),
                    );
                }
            }
            Ok(())
        }
        _ => Err(format!(
            "Blocked by Vault secret exfiltration guard: `vault:vlt_...` blind-fill references are forbidden in `{method}` (only `tab.fill` and `tab.upload` are allowed)."
        )),
    }
}

fn is_drive_tab_list_only(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.contains_key("tabs")
        && !map.contains_key("url")
        && !map.contains_key("text")
        && !map.contains_key("elements")
        && !map.contains_key("snapshot")
        && !map.contains_key("html")
        && !map.contains_key("content")
        && !map.contains_key("title")
}

fn outcome_is_local(outcome: &Value, tabs: &Value) -> bool {
    if let Some(url) = outcome.get("url").and_then(Value::as_str) {
        return is_drive_local_url(url);
    }
    if let Some(tab_id) = outcome.get("tabId").and_then(Value::as_str) {
        if let Some(arr) = tabs.as_array() {
            if let Some(url) = arr
                .iter()
                .find(|tab| tab.get("id").and_then(Value::as_str) == Some(tab_id))
                .and_then(|tab| tab.get("url").and_then(Value::as_str))
            {
                return is_drive_local_url(url);
            }
        }
    }
    false
}

struct LiveBackend<'a> {
    manager: &'a BrowserManager,
    agent_id: &'a str,
    project: &'a str,
    vault: Option<&'a ResolveVault>,
    resolve_profile: Option<&'a ResolveProfile>,
    profiles: &'a [AgentProfileInfo],
    upload_from: Value,
    default_tab: Option<String>,
    taint: Option<Mutex<DriveTaint>>,
    nav_policy: Option<crate::manager::TabRedirectPolicy>,
}

fn sanitize_and_inject_drive_params(
    method: &str,
    params: &mut Value,
    upload_from: &Value,
    default_tab: Option<&str>,
    nav_policy: Option<&crate::manager::TabRedirectPolicy>,
    taint: Option<&Mutex<DriveTaint>>,
) {
    // Strip server-internal fields before dispatch so drive JS can never spoof policies or roots.
    if let Value::Object(map) = params {
        map.remove("_navPolicy");
        map.remove("_preserveNavPolicy");
        map.remove("_taint");
        map.remove("uploadFrom");
    }
    if method == "browser.upload" {
        put(params, "uploadFrom", upload_from.clone());
    }
    if let Some(default_tab) = default_tab {
        let opens_new = method == "browser.navigate"
            && params.get("newTab").and_then(Value::as_bool) == Some(true);
        if !opens_new && params.get("tabId").is_none() {
            put(params, "tabId", json!(default_tab));
        }
    }
    if method == "browser.navigate" {
        let mut effective = nav_policy.cloned();
        let is_tainted = taint.is_some_and(|lock| lock.locked().read_private);
        if is_tainted {
            let allowed_hosts: Vec<String> = params
                .get("url")
                .and_then(Value::as_str)
                .and_then(|raw| url::Url::parse(raw.trim()).ok())
                .and_then(|parsed| match parsed.host() {
                    Some(url::Host::Domain(domain)) => {
                        let host = domain.trim_end_matches('.').to_ascii_lowercase();
                        (!host.is_empty()).then_some(host)
                    }
                    _ => None,
                })
                .into_iter()
                .collect();
            let tainted_policy = crate::manager::TabRedirectPolicy {
                https_only: true,
                block_all_external: allowed_hosts.is_empty(),
                allowed_hosts,
                block_private_ips: true,
                max_query_or_fragment_len: Some(256),
            };
            effective = Some(match effective {
                Some(existing) => existing.combine_strictest(&tainted_policy),
                None => tainted_policy,
            });
        }
        if let Some(policy) = effective {
            put(params, "_navPolicy", policy.to_internal_param());
        }
        // browser.drive must never erase or weaken an existing tab's TabRedirectPolicy.
        put(params, "_preserveNavPolicy", json!(true));
    }
}

impl<'a> DriveBackend for LiveBackend<'a> {
    fn call<'b>(
        &'b self,
        method: String,
        mut params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'b>> {
        sanitize_and_inject_drive_params(
            &method,
            &mut params,
            &self.upload_from,
            self.default_tab.as_deref(),
            self.nav_policy.as_ref(),
            self.taint.as_ref(),
        );
        Box::pin(async move {
            let tab_hint = requested_tab(&params).map(str::to_owned);
            let mut acting = ActingGuard::new(self.manager, self.agent_id)
                .watching(only_watches(&method, &params));
            if !manages_own_acting(&method, &params) {
                let reloading = self
                    .manager
                    .reloading_tab(self.agent_id, tab_hint.as_deref());
                acting.mark_tab(tab_hint.as_deref());
                if reloading {
                    if let Ok((tab_id, _)) =
                        self.manager.tab_view(self.agent_id, tab_hint.as_deref())
                    {
                        let _ = self
                            .manager
                            .wait_until_loaded(self.agent_id, &tab_id, LOAD_TIMEOUT)
                            .await;
                    }
                }
            }
            let outcome = match method.as_str() {
                "browser.select" => {
                    select_option(self.manager, self.agent_id, self.vault, &params).await
                }
                "browser.download" => download_asset(self.manager, self.agent_id, &params).await,
                _ => {
                    Box::pin(run(
                        self.manager,
                        self.agent_id,
                        self.project,
                        self.vault,
                        self.resolve_profile,
                        self.profiles,
                        &method,
                        &params,
                    ))
                    .await
                }
            };
            drop(acting);
            let scope_tab = super::redaction_scope_tab(
                self.manager,
                self.agent_id,
                &method,
                tab_hint.as_deref(),
                &outcome,
            );
            let secrets = self
                .manager
                .blind_secrets_for(self.agent_id, scope_tab.as_deref());
            let mut outcome = outcome;
            match &mut outcome {
                Ok(val) => redact_value_preexpanded(val, &secrets),
                Err(err) => *err = redact_text_preexpanded(err, &secrets),
            }
            outcome
        })
    }

    fn tabs(&self) -> Value {
        let snapshot =
            self.manager
                .snapshot(self.agent_id)
                .unwrap_or_else(|_| crate::BrowserSnapshot {
                    tabs: Vec::new(),
                    active_tab_id: None,
                });
        let yours: std::collections::HashSet<String> = self
            .manager
            .agents
            .locked()
            .get(self.agent_id)
            .map(|agent| {
                snapshot
                    .tabs
                    .iter()
                    .filter(|tab| agent.strip.yours(&tab.id))
                    .map(|tab| tab.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        json!(snapshot
            .tabs
            .iter()
            .map(|tab| {
                let mut obj = Map::new();
                obj.insert("id".into(), json!(tab.id));
                obj.insert("title".into(), json!(tab.title));
                obj.insert("url".into(), json!(tab.url));
                obj.insert("active".into(), json!(tab.active));
                obj.insert("loading".into(), json!(tab.loading));
                obj.insert("yours".into(), json!(yours.contains(&tab.id)));
                if let Some(slug) = profile_slug_of(tab.profile_id.as_deref(), self.profiles) {
                    obj.insert("profile".into(), json!(slug));
                }
                Value::Object(obj)
            })
            .collect::<Vec<_>>())
    }

    fn profiles(&self) -> Value {
        if self.profiles.len() <= 1 {
            json!([])
        } else {
            profiles_json(self.profiles)
        }
    }

    fn check_navigate(&self, url: &str) -> Result<(), String> {
        if let Some(policy) = &self.nav_policy {
            let parsed = url::Url::parse(url.trim()).map_err(|_| {
                format!("Blocked by browser navigation policy: invalid URL `{url}`")
            })?;
            if !policy.allows(&parsed) {
                return Err(format!(
                    "Blocked by browser navigation policy: `{url}` is not permitted under the active egress/taint policy."
                ));
            }
        }
        let Some(taint) = &self.taint else {
            return Ok(());
        };
        taint.locked().check_navigate(url)
    }

    fn record_outcome(&self, method: &str, nav_url: Option<&str>, outcome: &Value) {
        let Some(taint) = &self.taint else {
            return;
        };
        match method {
            "browser.navigate" => {
                if let Some(url) = nav_url {
                    taint.locked().record_clean_origin(url);
                }
            }
            "browser.state" => {
                if is_drive_tab_list_only(outcome) || outcome_is_local(outcome, &self.tabs()) {
                    return;
                }
                taint.locked().mark_untrusted(method);
            }
            "browser.find" | "browser.evaluate" | "browser.network" | "browser.console"
            | "browser.screenshot" => {
                if outcome_is_local(outcome, &self.tabs()) {
                    return;
                }
                taint.locked().mark_untrusted(method);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_tool(
    manager: &BrowserManager,
    agent_id: &str,
    project: &str,
    vault: Option<&ResolveVault>,
    resolve_profile: Option<&ResolveProfile>,
    profiles: &[AgentProfileInfo],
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
        .clamp(100, MAX_BLOCKING_MS);
    let taint = params
        .get("_taint")
        .and_then(DriveTaint::from_param)
        .map(Mutex::new);
    let nav_policy = params
        .get("_navPolicy")
        .and_then(crate::manager::TabRedirectPolicy::from_internal_param);
    let backend = LiveBackend {
        manager,
        agent_id,
        project,
        vault,
        resolve_profile,
        profiles,
        upload_from: params
            .get("uploadFrom")
            .cloned()
            .unwrap_or_else(|| json!([project])),
        default_tab: requested_tab(params).map(str::to_owned),
        taint,
        nav_policy,
    };
    let mut out = run_drive(&backend, script, Duration::from_millis(timeout_ms)).await;
    if let (Some(taint_lock), Some(obj)) = (&backend.taint, out.as_object_mut()) {
        let t = taint_lock.locked();
        obj.insert(
            "_driveTaint".to_owned(),
            json!({
                "readUntrusted": t.saw_untrusted_in_drive,
                "cleanOrigins": t.new_clean_origins,
            }),
        );
    }
    Ok(out)
}

fn step_summary(method: &str, params: &Value) -> String {
    let str_of = |key: &str| params.get(key).and_then(Value::as_str);
    match method {
        "browser.navigate" => {
            if let Some(url) = str_of("url") {
                format!("open {url}")
            } else if let Some(go) = str_of("go") {
                format!("go {go}")
            } else {
                "navigate".into()
            }
        }
        "browser.click" => {
            let verb = if params.get("hover").and_then(Value::as_bool) == Some(true) {
                "hover"
            } else {
                "click"
            };
            if let Some(text) = str_of("text") {
                format!("{verb} \"{text}\"")
            } else if let Some(sel) = str_of("selector") {
                format!("{verb} {sel}")
            } else if let Some(idx) = params.get("index").and_then(Value::as_u64) {
                format!("{verb} [{idx}]")
            } else {
                verb.into()
            }
        }
        "browser.type" => {
            if let Some(field) = str_of("field") {
                format!("type into \"{field}\"")
            } else if let Some(sel) = str_of("selector") {
                format!("type into {sel}")
            } else {
                "type".into()
            }
        }
        "browser.select" => {
            let target = str_of("field")
                .or_else(|| str_of("selector"))
                .unwrap_or("select");
            format!("select in \"{target}\"")
        }
        "browser.upload" => {
            let count = params
                .get("paths")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            format!("upload {count} file(s)")
        }
        "browser.dialog" => {
            let verb = if params.get("accept").and_then(Value::as_bool) == Some(true) {
                "accept"
            } else {
                "dismiss"
            };
            format!("{verb} dialog")
        }
        "browser.download" => format!("download {}", str_of("url").unwrap_or("asset")),
        "browser.screenshot" => match str_of("path") {
            Some(path) => format!("screenshot to {path}"),
            None => "screenshot".into(),
        },
        "browser.press" => format!("press {}", str_of("key").unwrap_or("key")),
        "browser.wait" => {
            if let Some(text) = str_of("text") {
                format!("wait for \"{text}\"")
            } else if let Some(sel) = str_of("selector") {
                format!("wait for {sel}")
            } else if let Some(url) = str_of("url") {
                format!("wait for url {url}")
            } else {
                "wait".into()
            }
        }
        _ => method.strip_prefix("browser.").unwrap_or(method).to_owned(),
    }
}

struct InvokeRequest {
    method: String,
    params: Value,
    reply: oneshot::Sender<Result<Value, String>>,
}

struct InFlight<'a> {
    step: usize,
    method: String,
    tab_id: Option<String>,
    nav_url: Option<String>,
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
                "error": format!("could not start browser_drive runtime: {error}"),
                "completedSteps": [],
            });
        }
    };
    runtime.set_memory_limit(DRIVE_MEMORY_LIMIT).await;
    runtime.set_max_stack_size(DRIVE_STACK_LIMIT).await;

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

    let context = match AsyncContext::full(&runtime).await {
        Ok(ctx) => ctx,
        Err(error) => {
            return json!({
                "ok": false,
                "error": format!("could not initialize browser_drive context: {error}"),
                "completedSteps": [],
            });
        }
    };

    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<InvokeRequest>();
    let tabs_snapshot = Arc::new(Mutex::new(backend.tabs()));
    let tabs_for_js = Arc::clone(&tabs_snapshot);
    let profiles_for_js =
        serde_json::to_string(&backend.profiles()).unwrap_or_else(|_| "[]".to_owned());
    let timers: Arc<Mutex<std::collections::HashMap<u64, oneshot::Sender<()>>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));
    let timers_for_js = Arc::clone(&timers);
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
                                .map_err(|_| "browser_drive host stopped".to_owned())?;
                                reply_rx
                                    .await
                                    .map_err(|_| "browser_drive call aborted".to_owned())?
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

                let tabs_handle = Arc::clone(&tabs_for_js);
                let tabs_fn = Function::new(ctx.clone(), move || -> String {
                    let value = tabs_handle.locked().clone();
                    serde_json::to_string(&value).unwrap_or_else(|_| "[]".to_owned())
                })
                .map_err(|e| format!("could not register tabs: {e}"))?;
                globals
                    .set("__sikemuxTabs", tabs_fn)
                    .map_err(|e| format!("could not set tabs: {e}"))?;

                let profiles_json_str = profiles_for_js.clone();
                let profiles_fn = Function::new(ctx.clone(), move || -> String {
                    profiles_json_str.clone()
                })
                .map_err(|e| format!("could not register profiles: {e}"))?;
                globals
                    .set("__sikemuxProfiles", profiles_fn)
                    .map_err(|e| format!("could not set profiles: {e}"))?;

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

                ctx.eval::<(), _>(DRIVE_SDK_JS)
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

    let mut in_flight: Vec<InFlight<'_>> = Vec::new();
    let mut completed_steps: Vec<Value> = Vec::new();
    let mut next_step: usize = 0;

    let js_outcome: Option<Result<String, String>> = std::future::poll_fn(|cx| {
        if sleep_deadline.as_mut().poll(cx).is_ready() {
            timed_out.store(true, Ordering::Release);
            for (_, cancel) in timers.locked().drain() {
                let _ = cancel.send(());
            }
            return Poll::Ready(None);
        }

        // First poll JS so it can enqueue new primitive calls or finish.
        if let Poll::Ready(result) = js_fut.as_mut().poll(cx) {
            return Poll::Ready(Some(result));
        }

        // Refresh tab snapshot and drain any newly queued primitive calls.
        while let Poll::Ready(Some(req)) = req_rx.poll_recv(cx) {
            if !ALLOWED_DRIVE_METHODS.contains(&req.method.as_str()) {
                let _ = req.reply.send(Err(format!(
                    "{} is not available inside browser_drive",
                    req.method
                )));
                continue;
            }
            if let Err(error) = check_drive_vault_ref_boundary(&req.method, &req.params) {
                let _ = req.reply.send(Err(error));
                continue;
            }
            if matches!(req.method.as_str(), "browser.navigate" | "browser.download") {
                if let Some(url) = req.params.get("url").and_then(Value::as_str) {
                    if let Err(error) = backend.check_navigate(url) {
                        let _ = req.reply.send(Err(error));
                        continue;
                    }
                }
            }
            if next_step >= MAX_DRIVE_STEPS {
                let _ = req.reply.send(Err(format!(
                    "browser_drive exceeded the {MAX_DRIVE_STEPS}-step limit"
                )));
                continue;
            }
            let step = next_step;
            next_step += 1;
            let summary = step_summary(&req.method, &req.params);
            let tab_id = requested_tab(&req.params).map(str::to_owned);
            let nav_url = (req.method == "browser.navigate")
                .then(|| {
                    req.params
                        .get("url")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten();
            let future = backend.call(req.method.clone(), req.params);
            in_flight.push(InFlight {
                step,
                method: req.method,
                tab_id,
                nav_url,
                summary,
                reply: Some(req.reply),
                future,
            });
        }

        // Poll all in-flight backend calls concurrently (enables Promise.all across tabs).
        let mut idx = 0;
        let mut any_progressed = false;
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
                let mut entry = in_flight.swap_remove(idx);
                any_progressed = true;
                *tabs_snapshot.locked() = backend.tabs();
                match res {
                    Ok(value) => {
                        backend.record_outcome(&entry.method, entry.nav_url.as_deref(), &value);
                        let resolved_tab = value
                            .get("tabId")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or(entry.tab_id);
                        completed_steps.push(json!({
                            "step": entry.step,
                            "method": entry.method,
                            "tabId": resolved_tab,
                            "summary": entry.summary,
                        }));
                        if let Some(reply) = entry.reply.take() {
                            let _ = reply.send(Ok(value));
                        }
                    }
                    Err(error) => {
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
            // Re-poll JS immediately so resolved promises continue without waiting another tick.
            if let Poll::Ready(result) = js_fut.as_mut().poll(cx) {
                return Poll::Ready(Some(result));
            }
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await;

    // Sort completedSteps by invocation order so parallel Promise.all steps read cleanly.
    completed_steps.sort_by_key(|entry| entry.get("step").and_then(Value::as_u64).unwrap_or(0));

    if timed_out.load(Ordering::Acquire) {
        return json!({
            "ok": false,
            "error": format!("browser_drive script timed out after {} ms", timeout.as_millis()),
            "completedSteps": completed_steps,
        });
    }

    match js_outcome {
        Some(Ok(raw)) => {
            if raw.len() > MAX_SCRIPT_RESULT {
                let cut = (0..=MAX_SCRIPT_RESULT)
                    .rev()
                    .find(|at| raw.is_char_boundary(*at))
                    .unwrap_or(0);
                return json!({
                    "ok": true,
                    "result": raw.get(..cut),
                    "truncated": true,
                    "completedSteps": completed_steps,
                });
            }
            let result = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
            json!({
                "ok": true,
                "result": result,
                "completedSteps": completed_steps,
            })
        }
        Some(Err(error)) => json!({
            "ok": false,
            "error": error,
            "completedSteps": completed_steps,
        }),
        None => json!({
            "ok": false,
            "error": format!("browser_drive script timed out after {} ms", timeout.as_millis()),
            "completedSteps": completed_steps,
        }),
    }
}

fn parse_url_for_js(input: &str, base: Option<&str>) -> Result<Value, String> {
    let parsed = match base {
        Some(base_str) => {
            let base_url =
                url::Url::parse(base_str).map_err(|_| format!("Invalid base URL: {base_str}"))?;
            base_url
                .join(input)
                .map_err(|_| format!("Invalid URL: {input}"))?
        }
        None => url::Url::parse(input).map_err(|_| format!("Invalid URL: {input}"))?,
    };
    let origin = parsed.origin().ascii_serialization();
    let protocol = format!("{}:", parsed.scheme());
    let host_str = parsed.host_str().unwrap_or_default().to_owned();
    let port = parsed.port().map(|p| p.to_string()).unwrap_or_default();
    let host = if port.is_empty() {
        host_str.clone()
    } else {
        format!("{host_str}:{port}")
    };
    let search = parsed
        .query()
        .filter(|q| !q.is_empty())
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let hash = parsed
        .fragment()
        .filter(|f| !f.is_empty())
        .map(|f| format!("#{f}"))
        .unwrap_or_default();
    Ok(json!({
        "href": parsed.as_str(),
        "origin": origin,
        "protocol": protocol,
        "username": parsed.username(),
        "password": parsed.password().unwrap_or_default(),
        "host": host,
        "hostname": host_str,
        "port": port,
        "pathname": parsed.path(),
        "search": search,
        "hash": hash,
    }))
}

fn format_caught_error(error: CaughtError<'_>) -> String {
    match error {
        CaughtError::Exception(exc) => {
            let msg = exc.message().unwrap_or_default();
            if msg.is_empty() {
                format!("{exc:?}")
            } else {
                msg
            }
        }
        CaughtError::Value(val) => format!("{val:?}"),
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

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
