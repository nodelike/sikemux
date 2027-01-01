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
const MAX_LOG_LINES: usize = 64;
const MAX_LOG_CHARS: usize = 1024;

const DESKTOP_SDK_JS: &str = r##"
(() => {
    const __invokeNative = globalThis.__sikemuxInvoke;
    const __sleepNative = globalThis.__sikemuxSleep;
    const __waitTimerNative = globalThis.__sikemuxWaitTimer;
    const __cancelTimerNative = globalThis.__sikemuxCancelTimer;
    const __logNative = globalThis.__sikemuxLog;
    delete globalThis.__sikemuxInvoke;
    delete globalThis.__sikemuxSleep;
    delete globalThis.__sikemuxWaitTimer;
    delete globalThis.__sikemuxCancelTimer;
    delete globalThis.__sikemuxLog;

    const __fmtArg = (v) => {
        if (typeof v === "string") return v;
        if (v === null) return "null";
        if (v === undefined) return "undefined";
        if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") return String(v);
        try {
            return JSON.stringify(v, (_k, val) => (typeof val === "function" || typeof val === "symbol") ? undefined : (typeof val === "bigint" ? String(val) : val));
        } catch {
            return String(v);
        }
    };
    const __emitLog = (level, args) => {
        if (typeof __logNative === "function") {
            __logNative(level, args.map(__fmtArg).join(" "));
        }
    };
    globalThis.console = Object.freeze({
        log: (...a) => __emitLog("log", a),
        info: (...a) => __emitLog("info", a),
        warn: (...a) => __emitLog("warn", a),
        error: (...a) => __emitLog("error", a),
        debug: (...a) => __emitLog("debug", a),
    });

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

    const isRefString = (s) => typeof s === "string" && /^(?:e\d+|s\d+:\d+)$/.test(s.trim());

    const parseKeyChord = (key, modifiers, opts) => {
        if (Array.isArray(modifiers)) {
            return { key: String(key), modifiers: modifiers.map(String), extra: opts || {} };
        }
        const extra = (modifiers && typeof modifiers === "object") ? modifiers : (opts || {});
        const raw = String(key || "").trim();
        if (!raw.includes("+") || raw === "+") {
            return { key: raw, modifiers: [], extra };
        }
        const parts = raw.split("+");
        let finalKey = "";
        if (parts.length >= 2 && parts[parts.length - 1] === "" && parts[parts.length - 2] === "") {
            finalKey = "=";
            parts.pop();
            parts.pop();
        } else {
            finalKey = (parts.pop() || "").trim();
        }
        const mods = [];
        for (const rawMod of parts) {
            const m = rawMod.trim().toLowerCase();
            if (!m) continue;
            if (m === "cmd" || m === "command" || m === "meta" || m === "super" || m === "⌘") {
                mods.push("cmd");
            } else if (m === "ctrl" || m === "control" || m === "⌃") {
                mods.push("ctrl");
            } else if (m === "alt" || m === "opt" || m === "option" || m === "⌥") {
                mods.push("alt");
            } else if (m === "shift" || m === "⇧") {
                mods.push("shift");
            } else {
                mods.push(m);
            }
        }
        return { key: finalKey || raw, modifiers: mods, extra };
    };

    const parseMenuPath = (menuPath) => {
        if (Array.isArray(menuPath)) {
            return menuPath.map((s) => String(s).trim()).filter(Boolean);
        }
        return String(menuPath || "")
            .split(/[>→]/)
            .map((s) => s.trim())
            .filter(Boolean);
    };

    const centerOf = (b) => {
        if (!b || typeof b !== "object") return null;
        if (typeof b.x === "number" && typeof b.y === "number" && typeof b.w === "number" && typeof b.h === "number") {
            return { x: b.x + b.w * 0.5, y: b.y + b.h * 0.5 };
        }
        if (typeof b.x === "number" && typeof b.y === "number") {
            return { x: b.x, y: b.y };
        }
        return null;
    };

    const INTERACTIVE_ROLES = new Set([
        "button", "textfield", "textarea", "checkbox", "radio", "link",
        "menuitem", "menubaritem", "combobox", "slider", "row", "tab",
    ]);

    const matchNodes = (nodes, predOrQuery, roleArg) => {
        if (!Array.isArray(nodes) || nodes.length === 0) return [];
        if (typeof predOrQuery === "function") return nodes.filter(predOrQuery);

        let text = "";
        let role = roleArg ? String(roleArg).toLowerCase() : null;
        let near = null;
        let exact = false;

        if (typeof predOrQuery === "string") {
            text = predOrQuery.trim().toLowerCase();
        } else if (predOrQuery && typeof predOrQuery === "object") {
            const rawText = predOrQuery.text !== undefined ? predOrQuery.text : predOrQuery.name;
            text = rawText !== undefined && rawText !== null ? String(rawText).trim().toLowerCase() : "";
            if (predOrQuery.role) role = String(predOrQuery.role).toLowerCase();
            if (predOrQuery.near !== undefined) near = predOrQuery.near;
            exact = Boolean(predOrQuery.exact);
        }

        let anchorPt = null;
        if (near) {
            if (typeof near === "string") {
                const anchorMatches = matchNodes(nodes, near);
                if (anchorMatches.length > 0) anchorPt = centerOf(anchorMatches[0].bounds);
            } else if (typeof near === "object") {
                anchorPt = centerOf(near.bounds || near);
            }
        }

        const scored = [];
        for (const n of nodes) {
            const nRole = String(n.role || "").toLowerCase();
            if (role && nRole !== role) continue;
            const fields = [n.name, n.value, n.description]
                .filter((s) => typeof s === "string" && s.length > 0)
                .map((s) => s.trim().toLowerCase());
            let quality = 0;
            if (text) {
                const hasExact = fields.some((f) => f === text);
                const hasContains = hasExact || fields.some((f) => f.includes(text));
                if (exact && !hasExact) continue;
                if (!hasContains) continue;
                quality = hasExact ? 2 : 1;
            } else {
                quality = 1;
            }
            const interactiveBonus = INTERACTIVE_ROLES.has(nRole) ? 1 : 0;
            const enabledBonus = n.enabled === false ? 0 : 1;
            let dist = 0;
            if (anchorPt) {
                const pt = centerOf(n.bounds);
                dist = pt ? Math.hypot(pt.x - anchorPt.x, pt.y - anchorPt.y) : 1e9;
            }
            scored.push({ node: n, quality, interactiveBonus, enabledBonus, dist });
        }

        scored.sort((a, b) => {
            if (anchorPt && Math.abs(a.dist - b.dist) > 1) return a.dist - b.dist;
            if (b.quality !== a.quality) return b.quality - a.quality;
            if (b.enabledBonus !== a.enabledBonus) return b.enabledBonus - a.enabledBonus;
            return b.interactiveBonus - a.interactiveBonus;
        });

        return scored.map((s) => s.node);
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

    const defineHidden = (obj, name, value) => {
        Object.defineProperty(obj, name, {
            value,
            enumerable: false,
            writable: true,
            configurable: true,
        });
    };

    const attachTreeHelpers = (res, includeNodesInJson) => {
        if (!res || typeof res !== "object") return res;
        const nodes = Array.isArray(res.nodes) ? res.nodes : [];
        const out = { ...res };
        if (!includeNodesInJson) {
            delete out.nodes;
            defineHidden(out, "nodes", nodes);
        }
        defineHidden(out, "find", (predOrQuery, role) => {
            const matches = matchNodes(nodes, predOrQuery, role);
            return matches.length > 0 ? matches[0] : null;
        });
        defineHidden(out, "all", (predOrQuery, role) => matchNodes(nodes, predOrQuery, role));
        defineHidden(out, "filter", (predOrQuery, role) => matchNodes(nodes, predOrQuery, role));
        defineHidden(out, "toJSON", () => {
            const plain = {};
            for (const k of Object.keys(out)) {
                if (!includeNodesInJson && k === "nodes") continue;
                const v = out[k];
                if (typeof v !== "function") plain[k] = v;
            }
            return plain;
        });
        return out;
    };

    const matchOcrObservations = (observations, predOrQuery) => {
        if (!Array.isArray(observations) || observations.length === 0) return [];
        if (typeof predOrQuery === "function") return observations.filter(predOrQuery);

        let text = "";
        let exact = false;
        let near = null;
        if (typeof predOrQuery === "string") {
            text = predOrQuery.trim().toLowerCase();
        } else if (predOrQuery && typeof predOrQuery === "object") {
            const rawText = predOrQuery.text !== undefined ? predOrQuery.text : predOrQuery.name;
            text = rawText !== undefined && rawText !== null ? String(rawText).trim().toLowerCase() : "";
            exact = Boolean(predOrQuery.exact);
            if (predOrQuery.near !== undefined) near = predOrQuery.near;
        }
        if (!text) return observations.slice();

        let anchorPt = null;
        if (near) {
            if (typeof near === "string") {
                const anchors = matchOcrObservations(observations, near);
                if (anchors.length > 0) anchorPt = centerOf(anchors[0].bounds);
            } else if (typeof near === "object") {
                anchorPt = centerOf(near.bounds || near);
            }
        }

        const scored = [];
        for (const obs of observations) {
            const val = String(obs.text || "").trim().toLowerCase();
            if (!val) continue;
            const hasExact = val === text;
            const hasContains = hasExact || val.includes(text);
            if (exact && !hasExact) continue;
            if (!hasContains) continue;
            const quality = hasExact ? 2 : 1;
            const conf = typeof obs.confidence === "number" ? obs.confidence : 0;
            let dist = 0;
            if (anchorPt) {
                const pt = centerOf(obs.bounds);
                dist = pt ? Math.hypot(pt.x - anchorPt.x, pt.y - anchorPt.y) : 1e9;
            }
            scored.push({ obs, quality, conf, dist });
        }
        scored.sort((a, b) => {
            if (anchorPt && Math.abs(a.dist - b.dist) > 1) return a.dist - b.dist;
            if (b.quality !== a.quality) return b.quality - a.quality;
            return b.conf - a.conf;
        });
        return scored.map((s) => s.obs);
    };

    const attachOcrHelpers = (res) => {
        if (!res || typeof res !== "object") return res;
        const rawObs = Array.isArray(res.observations) ? res.observations : [];
        const observations = rawObs.map((o, idx) => ({
            ...o,
            ref: o.ref || `v${idx + 1}`,
            source: "ocr",
            name: o.text,
        }));
        const out = { ...res, observations };
        defineHidden(out, "find", (query) => {
            const matches = matchOcrObservations(observations, query);
            return matches.length > 0 ? matches[0] : null;
        });
        defineHidden(out, "all", (query) => matchOcrObservations(observations, query));
        defineHidden(out, "toJSON", () => {
            const plain = {};
            for (const k of Object.keys(out)) {
                const v = out[k];
                if (typeof v !== "function") plain[k] = v;
            }
            return plain;
        });
        return out;
    };

    const WIN_VALID_METHODS =
        "snapshot, tree, find, readText, ocr, invoke, click, clickText, doubleClick, rightClick, move, setValue, fill, type, pasteText, pasteImage, attachFile, saveAs, search, key, scroll, drag, selectText, menu, invokeMenu, setFrame, activate, park, restore, screenshot, waitForSettle, waitFor";

    const makeWindow = (meta, sessionId) => {
        const windowId = meta.windowId;
        const pid = meta.pid;
        let currentStateId = null;

        const base = (extra) => ({
            windowId,
            pid,
            ...(sessionId ? { sessionId } : {}),
            ...(extra || {}),
        });

        const describeTarget = (target) => {
            if (typeof target === "string") return `"${target}"`;
            if (target && typeof target === "object") {
                const parts = [];
                if (target.role) parts.push(`role=${target.role}`);
                if (target.text !== undefined) parts.push(`text="${target.text}"`);
                else if (target.name !== undefined) parts.push(`name="${target.name}"`);
                if (target.near !== undefined) parts.push("near=...");
                if (parts.length > 0) return parts.join(" ");
            }
            return "target";
        };

        const isSemanticQuery = (target) => {
            if (typeof target === "string") return !isRefString(target);
            if (!target || typeof target !== "object") return false;
            if (typeof target.token === "string" || typeof target.ref === "string") return false;
            if (typeof target.x === "number" && typeof target.y === "number") return false;
            return (
                target.text !== undefined ||
                target.name !== undefined ||
                target.role !== undefined ||
                target.near !== undefined
            );
        };

        const fetchSnapshot = async (opts) => {
            const userOpts = opts || {};
            const includeNodesInJson = userOpts.includeNodes === true;
            const wantDiff = userOpts.diff === true;
            const p = base({
                ...userOpts,
                includeNodes: wantDiff ? includeNodesInJson : true,
                bounds: Boolean(userOpts.bounds),
            });
            const res = await invoke("desktop.state", p);
            if (res && typeof res.stateId === "string") {
                currentStateId = res.stateId;
            }
            return attachTreeHelpers(res, includeNodesInJson);
        };

        const clampTimeout = (raw, fallback) =>
            (typeof raw === "number" && Number.isFinite(raw))
                ? Math.min(30000, Math.max(0, raw))
                : fallback;

        const resolveTarget = async (target, opts, requireActionable) => {
            const cleanOpts = { ...(opts || {}) };
            const timeoutMs = clampTimeout(cleanOpts.timeoutMs, 3000);
            const ocrFallback = cleanOpts.ocr !== false && cleanOpts.ocrFallback === true;
            const ocrMinConfidence = cleanOpts.minConfidence;
            const ocrAccurate = cleanOpts.accurate;
            delete cleanOpts.timeoutMs;
            delete cleanOpts.ocr;
            delete cleanOpts.ocrFallback;
            delete cleanOpts.minConfidence;
            delete cleanOpts.accurate;

            if (typeof target === "string") {
                if (isRefString(target)) {
                    return {
                        token: target.trim(),
                        ...(currentStateId && !cleanOpts.stateId ? { stateId: currentStateId } : {}),
                        ...cleanOpts,
                    };
                }
            } else if (target && typeof target === "object") {
                if (target.source === "ocr" && target.bounds) {
                    const pt = centerOf(target.bounds);
                    if (pt) {
                        return { x: pt.x, y: pt.y, ...cleanOpts };
                    }
                }
                if (typeof target.token === "string") {
                    return {
                        token: target.token,
                        ...(currentStateId && !cleanOpts.stateId ? { stateId: currentStateId } : {}),
                        ...cleanOpts,
                    };
                }
                if (typeof target.ref === "string") {
                    return {
                        token: target.ref,
                        ...(currentStateId && !cleanOpts.stateId ? { stateId: currentStateId } : {}),
                        ...cleanOpts,
                    };
                }
                if (typeof target.x === "number" && typeof target.y === "number") {
                    return { x: target.x, y: target.y, ...cleanOpts };
                }
            }

            if (!isSemanticQuery(target)) {
                return { ...(target && typeof target === "object" ? target : {}), ...cleanOpts };
            }

            const tryOcrMatch = async () => {
                if (!ocrFallback) return null;
                if (target && typeof target === "object" && target.role) return null;
                try {
                    const ocrRes = await methods.ocr({
                        ...(ocrMinConfidence !== undefined ? { minConfidence: ocrMinConfidence } : {}),
                        ...(ocrAccurate !== undefined ? { accurate: ocrAccurate } : {}),
                    });
                    const ocrMatches = matchOcrObservations(ocrRes.observations || [], target);
                    const hit = ocrMatches[0];
                    if (hit && hit.bounds) {
                        const pt = centerOf(hit.bounds);
                        if (pt) {
                            return { x: pt.x, y: pt.y, ...cleanOpts };
                        }
                    }
                } catch {
                    // Graceful fallback: keep original AX error if OCR is unsupported or denied.
                }
                return null;
            };

            const started = Date.now();
            let triedEarlyOcr = false;
            while (true) {
                const snap = await fetchSnapshot({ includeNodes: false });
                const nodes = snap.nodes || [];
                const matches = matchNodes(nodes, target);
                const chosen = requireActionable
                    ? (matches.find((n) => n.enabled !== false) || null)
                    : (matches[0] || null);
                if (chosen) {
                    return {
                        token: chosen.token || chosen.ref,
                        ...(snap.stateId ? { stateId: snap.stateId } : {}),
                        ...cleanOpts,
                    };
                }
                if (ocrFallback && !triedEarlyOcr && nodes.length <= 8) {
                    triedEarlyOcr = true;
                    const ocrHit = await tryOcrMatch();
                    if (ocrHit) return ocrHit;
                }
                const elapsed = Date.now() - started;
                if (elapsed >= timeoutMs) {
                    if (ocrFallback && !triedEarlyOcr) {
                        const ocrHit = await tryOcrMatch();
                        if (ocrHit) return ocrHit;
                    }
                    throw new Error(
                        `Could not find ${describeTarget(target)} in ${meta.app} after ${timeoutMs}ms.\nHint: call win.snapshot() or win.ocr() to inspect available elements or pass a different role/label.`
                    );
                }
                await sleep(Math.min(150, Math.max(25, timeoutMs - elapsed)));
            }
        };

        const act = async (params) => {
            const res = await invoke("desktop.act", base(params));
            if (res && typeof res.stateId === "string") {
                currentStateId = res.stateId;
            }
            if (res && typeof res === "object" && res.afterSnapshot && typeof res.afterSnapshot === "object") {
                const wantNodes = Boolean(params && params.afterSnapshot && params.afterSnapshot.includeNodes === true);
                return { ...res, afterSnapshot: attachTreeHelpers(res.afterSnapshot, wantNodes) };
            }
            return res;
        };

        const proto = {};
        const methods = {
            toJSON() {
                return {
                    windowId,
                    pid,
                    app: meta.app,
                    bundleId: meta.bundleId || null,
                    title: meta.title || "",
                    bounds: meta.bounds,
                    onCurrentSpace: Boolean(meta.onCurrentSpace),
                    frontmost: Boolean(meta.frontmost),
                    minimized: Boolean(meta.minimized),
                    scale: typeof meta.scale === "number" ? meta.scale : 1,
                    elevated: Boolean(meta.elevated),
                };
            },
            snapshot(opts) {
                return fetchSnapshot(opts);
            },
            tree(opts) {
                return fetchSnapshot(opts);
            },
            async find(query, opts) {
                const snap = await fetchSnapshot({ includeNodes: false });
                const matches = matchNodes(snap.nodes || [], query, opts && opts.role);
                if (matches.length > 0) {
                    return (opts && opts.all === true) ? matches : matches[0];
                }
                const canOcr =
                    !(opts && opts.ocr === false) &&
                    !(opts && opts.role) &&
                    !(query && typeof query === "object" && query.role) &&
                    typeof query !== "function";
                if (canOcr) {
                    try {
                        const ocrRes = await methods.ocr({
                            ...(opts && opts.minConfidence !== undefined ? { minConfidence: opts.minConfidence } : {}),
                            ...(opts && opts.accurate !== undefined ? { accurate: opts.accurate } : {}),
                        });
                        const ocrMatches = matchOcrObservations(ocrRes.observations || [], query);
                        if (ocrMatches.length > 0) {
                            return (opts && opts.all === true) ? ocrMatches : ocrMatches[0];
                        }
                    } catch {
                        // Ignore OCR errors in fallback path so AX-only platforms behave identically.
                    }
                }
                return (opts && opts.all === true) ? [] : null;
            },
            async ocr(opts) {
                const o = opts || {};
                const res = await invoke("desktop.ocr", base({
                    accurate: o.accurate !== false,
                    ...o,
                }));
                return attachOcrHelpers(res);
            },
            async readText(opts) {
                const snap = await fetchSnapshot({ includeNodes: false, ...(opts || {}) });
                const lines = [];
                let last = "";
                for (const n of (snap.nodes || [])) {
                    const role = String(n.role || "").toLowerCase();
                    if (
                        role === "text" || role === "heading" || role === "cell" ||
                        role === "textfield" || role === "textarea" || role === "button" ||
                        role === "link" || role === "menuitem"
                    ) {
                        const part = (n.value && String(n.value).trim()) || (n.name && String(n.name).trim()) || "";
                        if (part && part !== last) {
                            lines.push(part);
                            last = part;
                        }
                    }
                }
                return lines.join("\n");
            },
            async invoke(target, opts) {
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "invoke", ...resolved });
            },
            async click(target, opts) {
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "click", ...resolved });
            },
            clickText(label, opts) {
                const query = {
                    text: requireText(label, "win.clickText"),
                    ...(opts && opts.role ? { role: opts.role } : {}),
                    ...(opts && opts.near !== undefined ? { near: opts.near } : {}),
                    ...(opts && opts.exact ? { exact: true } : {}),
                };
                const rest = { ocrFallback: true, ...(opts || {}) };
                delete rest.role;
                delete rest.near;
                delete rest.exact;
                return methods.click(query, rest);
            },
            async doubleClick(target, opts) {
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "double_click", ...resolved });
            },
            async rightClick(target, opts) {
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "right_click", ...resolved });
            },
            async move(target, opts) {
                const resolved = await resolveTarget(target, opts, false);
                return act({ kind: "move", ...resolved });
            },
            async setValue(target, text, opts) {
                const value = requireText(text, "win.setValue");
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "set_value", ...resolved, text: value });
            },
            async fill(target, text, opts) {
                const value = requireText(text, "win.fill");
                const resolved = await resolveTarget(target, opts, true);
                return act({ kind: "fill", replace: true, ...resolved, text: value });
            },
            type(text, opts) {
                const value = requireText(text, "win.type");
                return act({ kind: "type", text: value, ...(opts || {}) });
            },
            async pasteText(textOrTarget, textOrOpts, maybeOpts) {
                if (typeof textOrOpts === "string") {
                    const value = requireText(textOrOpts, "win.pasteText");
                    const resolved = await resolveTarget(textOrTarget, maybeOpts, true);
                    return act({ kind: "paste_text", ...resolved, text: value });
                }
                const value = requireText(textOrTarget, "win.pasteText");
                return act({ kind: "paste_text", text: value, ...(textOrOpts || {}) });
            },
            async pasteImage(path, opts) {
                const filePath = requireText(path, "win.pasteImage").trim();
                const extra = { ...(opts || {}) };
                if (extra.target !== undefined) {
                    const tgt = extra.target;
                    delete extra.target;
                    const resolved = await resolveTarget(tgt, extra, true);
                    return act({ kind: "paste_image", ...resolved, path: filePath });
                }
                return act({ kind: "paste_image", path: filePath, ...extra });
            },
            async attachFile(path, opts) {
                const rawPath = requireText(path, "win.attachFile").trim();
                const checked = await invoke("desktop.validate_path", {
                    path: rawPath,
                    allowMissingLeaf: false,
                });
                const filePath = (checked && checked.path) || rawPath;
                const o = opts || {};
                if (o.trigger !== undefined) {
                    await methods.click(o.trigger, { delivery: "foreground" });
                    await sleep(250);
                } else if (o.shortcut) {
                    await methods.key(o.shortcut, { delivery: "foreground" });
                    await sleep(250);
                }
                await methods.key("Cmd+Shift+G", { delivery: "foreground" });
                await sleep(200);
                await methods.pasteText(filePath, { delivery: "foreground" });
                await sleep(150);
                await methods.key("Enter", { delivery: "foreground" });
                await sleep(250);
                await methods.key("Enter", { delivery: "foreground" });
                return { ok: true, path: filePath };
            },
            async saveAs(path, opts) {
                const rawPath = requireText(path, "win.saveAs").trim();
                const checked = await invoke("desktop.validate_path", {
                    path: rawPath,
                    allowMissingLeaf: true,
                });
                const filePath = (checked && checked.path) || rawPath;
                const o = opts || {};
                if (!o.dialogOpen) {
                    await methods.key(o.shortcut || "Cmd+Shift+S", { delivery: "foreground" });
                    await sleep(250);
                }
                await methods.key("Cmd+Shift+G", { delivery: "foreground" });
                await sleep(200);
                await methods.pasteText(filePath, { delivery: "foreground" });
                await sleep(150);
                await methods.key("Enter", { delivery: "foreground" });
                await sleep(250);
                await methods.key("Enter", { delivery: "foreground" });
                return { ok: true, path: filePath };
            },
            async search(query, opts) {
                const text = requireText(query, "win.search");
                const o = opts || {};
                if (o.target !== undefined) {
                    await methods.click(o.target);
                } else {
                    await methods.key(o.shortcut || "Cmd+K");
                }
                await sleep(150);
                await methods.type(text, { replace: Boolean(o.replace) });
                if (o.submit !== false) {
                    await sleep(150);
                    await methods.key("Enter");
                }
                return { ok: true, query: text };
            },
            key(key, modifiers, opts) {
                const parsed = parseKeyChord(key, modifiers, opts);
                return act({ kind: "key", key: parsed.key, modifiers: parsed.modifiers, ...parsed.extra });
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
            async selectText(target, start, length, opts) {
                const resolved = await resolveTarget(target, opts, true);
                return act({
                    kind: "select_text",
                    ...resolved,
                    selectionStart: start,
                    selectionLength: length,
                });
            },
            menu(menuPath, opts) {
                return act({ kind: "invoke_menu", menuPath: parseMenuPath(menuPath), ...(opts || {}) });
            },
            invokeMenu(menuPath, opts) {
                return act({ kind: "invoke_menu", menuPath: parseMenuPath(menuPath), ...(opts || {}) });
            },
            setFrame(frame, opts) {
                return act({ kind: "window_frame", frame, ...(opts || {}) });
            },
            async activate(opts) {
                const res = await act({ kind: "activate", delivery: "foreground", ...(opts || {}) });
                if (res && res.ok) {
                    meta = {
                        ...meta,
                        ...(typeof res.onCurrentSpace === "boolean" ? { onCurrentSpace: res.onCurrentSpace } : {}),
                        ...(typeof res.frontmost === "boolean" ? { frontmost: res.frontmost } : {}),
                    };
                }
                return res;
            },
            async park(opts) {
                const o = typeof opts === "string"
                    ? (opts.trim() ? { sessionId: opts.trim() } : {})
                    : (opts && typeof opts === "object" ? opts : {});
                const res = await invoke("desktop.isolated", {
                    operation: "park",
                    windowId,
                    pid,
                    ...(sessionId ? { sessionId } : {}),
                    ...o,
                });
                if (res && res.frame && typeof res.frame === "object") {
                    meta = { ...meta, bounds: res.frame, onCurrentSpace: true };
                }
                return res;
            },
            restore(opts) {
                const o = typeof opts === "string"
                    ? (opts.trim() ? { sessionId: opts.trim() } : {})
                    : (opts && typeof opts === "object" ? opts : {});
                return invoke("desktop.isolated", {
                    operation: "restore",
                    windowId,
                    pid,
                    ...(sessionId ? { sessionId } : {}),
                    ...o,
                });
            },
            screenshot(opts) {
                return invoke("desktop.screenshot", base(opts));
            },
            waitForSettle(opts) {
                const o = { ...(opts || {}) };
                if (o.timeoutMs !== undefined) {
                    o.timeoutMs = clampTimeout(o.timeoutMs, 5000);
                }
                return invoke("desktop.wait", base(o));
            },
            async waitFor(targetOrOpts, opts) {
                if (typeof targetOrOpts === "string") {
                    const extra = opts || {};
                    const p = {
                        ...extra,
                        labelContains: targetOrOpts,
                        timeoutMs: clampTimeout(extra.timeoutMs, 3000),
                    };
                    const res = await invoke("desktop.wait", base(p));
                    if (res && typeof res.stateId === "string") currentStateId = res.stateId;
                    return res;
                }
                const o = targetOrOpts || {};
                const timeoutMs = clampTimeout(o.timeoutMs, 3000);
                if (o.near !== undefined || o.exact === true) {
                    const resolved = await resolveTarget(o, { timeoutMs }, false);
                    return { met: true, stateId: resolved.stateId, match: { token: resolved.token } };
                }
                const p = {
                    ...(o.text !== undefined ? { labelContains: String(o.text) } : {}),
                    ...(o.name !== undefined && o.text === undefined ? { labelContains: String(o.name) } : {}),
                    ...o,
                    timeoutMs,
                };
                delete p.text;
                delete p.name;
                const res = await invoke("desktop.wait", base(p));
                if (res && typeof res.stateId === "string") currentStateId = res.stateId;
                return res;
            },
        };

        for (const [k, fn] of Object.entries(methods)) {
            defineHidden(proto, k, fn);
        }

        const win = Object.create(proto);
        Object.defineProperties(win, {
            id: { get: () => windowId, enumerable: false },
            windowId: { get: () => windowId, enumerable: true },
            pid: { get: () => pid, enumerable: true },
            app: { get: () => meta.app, enumerable: true },
            bundleId: { get: () => meta.bundleId || null, enumerable: true },
            title: { get: () => meta.title || "", enumerable: true },
            bounds: { get: () => meta.bounds, enumerable: true },
            onCurrentSpace: { get: () => Boolean(meta.onCurrentSpace), enumerable: true },
            frontmost: { get: () => Boolean(meta.frontmost), enumerable: true },
            minimized: { get: () => Boolean(meta.minimized), enumerable: true },
            scale: { get: () => (typeof meta.scale === "number" ? meta.scale : 1), enumerable: true },
            elevated: { get: () => Boolean(meta.elevated), enumerable: true },
        });

        return new Proxy(win, {
            get(target, prop, receiver) {
                if (typeof prop === "symbol" || prop in target || prop === "then" || prop === "toJSON") {
                    return Reflect.get(target, prop, receiver);
                }
                return () => {
                    throw new TypeError(`win.${prop} is not a method. Valid methods: ${WIN_VALID_METHODS}`);
                };
            },
        });
    };

    const clipboardApi = Object.freeze({
        read() {
            return invoke("desktop.clipboard_read", {});
        },
        write(text, opts) {
            return invoke("desktop.clipboard_write", {
                text: requireText(text, "desktop.clipboard.write"),
                transient: Boolean(opts && opts.transient),
            });
        },
    });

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
        async focusedWindow(opts) {
            const list = await desktopApi.windows(opts);
            return list.find((w) => w.frontmost) || list.find((w) => w.onCurrentSpace) || list[0] || null;
        },
        async open(appOrBundleId, opts) {
            const query = String(appOrBundleId || "").trim();
            if (!query) throw new Error("desktop.open requires an app name or bundleId");
            const o = opts || {};
            const sid = o.sessionId;
            const isoRaw = o.isolatedDesktop !== undefined ? o.isolatedDesktop : o.isolated_desktop;
            const isolatedDesktop = Boolean(isoRaw);
            const parkSession = (typeof isoRaw === "string" && isoRaw.trim()) ? isoRaw.trim() : sid;
            const shouldActivate = o.activate !== false && !isolatedDesktop;
            const timeoutMs = (typeof o.timeoutMs === "number" && Number.isFinite(o.timeoutMs))
                ? Math.min(30000, Math.max(0, o.timeoutMs))
                : 8000;
            const findExisting = async () => {
                const res = await invoke("desktop.windows", { app: query, ...(sid ? { sessionId: sid } : {}) });
                return (res && res.windows) || [];
            };
            let list = await findExisting();
            if (list.length === 0) {
                await invoke("desktop.launch", { app: query, ...(!shouldActivate ? { background: true } : {}) });
                const started = Date.now();
                while (list.length === 0 && Date.now() - started < timeoutMs) {
                    await sleep(200);
                    list = await findExisting();
                }
            }
            if (list.length === 0) {
                throw new Error(`Launched '${query}', but no window appeared within ${timeoutMs}ms.`);
            }
            const win = makeWindow(list[0], sid);
            if (isolatedDesktop) {
                await win.park(parkSession ? { sessionId: parkSession } : undefined);
            } else if (shouldActivate) {
                await win.activate();
            }
            return win;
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
            const id = (typeof windowId === "string" && /^\d+$/.test(windowId.trim()))
                ? Number(windowId.trim())
                : windowId;
            if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0) {
                throw new Error(`invalid windowId: ${windowId}`);
            }
            const sid = opts && opts.sessionId;
            const res = await invoke("desktop.windows", { windowId: id, ...(sid ? { sessionId: sid } : {}) });
            const found = ((res && res.windows) || []).find((w) => w.windowId === id);
            if (!found) throw new Error(`window ${id} not found`);
            return makeWindow(found, sid);
        },
        clipboard: clipboardApi,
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
                throw new TypeError(`desktop.${prop} is not a method. Valid methods: capabilities, apps, windows, focusedWindow, open, app, window, clipboard, isolated`);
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
    "desktop.ocr",
    "desktop.wait",
    "desktop.isolated",
    "desktop.clipboard_read",
    "desktop.clipboard_write",
    "desktop.launch",
    "desktop.validate_path",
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

impl LeaseGuard<'_> {
    fn disarm(&mut self) {
        self.lease_id = 0;
    }
}

impl Drop for LeaseGuard<'_> {
    fn drop(&mut self) {
        if self.lease_id != 0 {
            self.manager.end_lease(self.lease_id);
        }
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
    let mut lease = LeaseGuard { manager, lease_id };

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

    // Await lease teardown (restoring parked windows & dropping empty virtual displays) before
    // returning; disarm only afterward so future cancellation mid-await still runs LeaseGuard::drop.
    manager.end_lease_await(lease_id).await;
    lease.disarm();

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
                .unwrap_or("auto");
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
        "desktop.ocr" => "ocr".into(),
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
    started: Instant,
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
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let timers_for_js = Arc::clone(&timers);
    let logs_for_js = Arc::clone(&logs);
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

                let logs_push = Arc::clone(&logs_for_js);
                let log_fn = Function::new(ctx.clone(), move |level: String, text: String| {
                    let mut buf = logs_push.locked();
                    if buf.len() >= MAX_LOG_LINES {
                        return;
                    }
                    let trimmed: String = text.chars().take(MAX_LOG_CHARS).collect();
                    if level == "log" || level == "info" {
                        buf.push(trimmed);
                    } else {
                        buf.push(format!("[{level}] {trimmed}"));
                    }
                })
                .map_err(|e| format!("could not register log: {e}"))?;
                globals
                    .set("__sikemuxLog", log_fn)
                    .map_err(|e| format!("could not set log: {e}"))?;

                ctx.eval::<(), _>(DESKTOP_SDK_JS)
                    .catch(&ctx)
                    .map_err(format_caught_error)?;

                let wrapped = format!(
                    "(async () => {{\n\
                     const __val = await (async () => {{\n{script_owned}\n}})();\n\
                     const __seen = new WeakSet();\n\
                     return JSON.stringify(__val === undefined ? null : __val, (_k, v) => {{\n\
                         if (typeof v === 'function' || typeof v === 'symbol') return undefined;\n\
                         if (typeof v === 'bigint') return String(v);\n\
                         if (typeof v === 'object' && v !== null) {{\n\
                             if (__seen.has(v)) return '[circular]';\n\
                             __seen.add(v);\n\
                         }}\n\
                         return v;\n\
                     }}) ?? 'null';\n\
                     }})()"
                );

                let promise: Promise<'_> =
                    ctx.eval(wrapped).catch(&ctx).map_err(format_caught_error)?;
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
                started: Instant::now(),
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
                let elapsed_ms = done.started.elapsed().as_millis() as u64;
                progressed = true;
                match &res {
                    Ok(_) => {
                        completed_steps.push(json!({
                            "step": done.step,
                            "method": done.method,
                            "summary": done.summary,
                            "elapsedMs": elapsed_ms,
                            "ok": true,
                        }));
                    }
                    Err(err) => {
                        completed_steps.push(json!({
                            "step": done.step,
                            "method": done.method,
                            "summary": done.summary,
                            "elapsedMs": elapsed_ms,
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

    let captured_logs: Vec<String> = std::mem::take(&mut *logs.locked());
    let attach_logs = |out: &mut Value| {
        if !captured_logs.is_empty() {
            if let Some(map) = out.as_object_mut() {
                map.insert("logs".into(), json!(captured_logs));
            }
        }
    };

    if let Some(held) = held_write {
        let mut out = json!({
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
        attach_logs(&mut out);
        return out;
    }

    if agent_cancel.load(Ordering::Acquire) {
        let mut out = json!({
            "ok": false,
            "error": "[human_takeover] desktop_drive cancelled",
            "completedSteps": completed_steps,
        });
        attach_logs(&mut out);
        return out;
    }

    if timed_out.load(Ordering::Acquire) {
        let mut out = json!({
            "ok": false,
            "error": format!("desktop_drive timed out after {} ms", timeout.as_millis()),
            "completedSteps": completed_steps,
        });
        attach_logs(&mut out);
        return out;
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
            attach_logs(&mut out);
            out
        }
        Some(Err(error)) => {
            let mut out = json!({
                "ok": false,
                "error": error,
                "completedSteps": completed_steps,
            });
            attach_logs(&mut out);
            out
        }
        None => {
            let mut out = json!({
                "ok": false,
                "error": "desktop_drive terminated early",
                "completedSteps": completed_steps,
            });
            attach_logs(&mut out);
            out
        }
    }
}

/// Recursively lifts all `{ data, mimeType: "image/..." }` payloads anywhere inside `value`
/// to the top level (`data`/`mimeType` for the first image, plus `images` array when multiple
/// images are returned) so MCP renders them as native image blocks without duplicating base64.
fn lift_image_payload(value: &mut Value, out: &mut Value) {
    fn collect(val: &mut Value, images: &mut Vec<(Value, Value)>) {
        match val {
            Value::Object(obj) => {
                let is_img = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.starts_with("image/"));
                if is_img && obj.get("data").and_then(Value::as_str).is_some() {
                    if let (Some(data), Some(mime)) = (obj.remove("data"), obj.remove("mimeType")) {
                        images.push((data, mime));
                    }
                }
                for child in obj.values_mut() {
                    collect(child, images);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect(item, images);
                }
            }
            _ => {}
        }
    }

    let mut images = Vec::new();
    collect(value, &mut images);
    if images.is_empty() {
        return;
    }
    let Some(out_map) = out.as_object_mut() else {
        return;
    };
    if let Some((first_data, first_mime)) = images.first() {
        out_map.insert("data".into(), first_data.clone());
        out_map.insert("mimeType".into(), first_mime.clone());
    }
    if images.len() > 1 {
        let arr: Vec<Value> = images
            .into_iter()
            .map(|(data, mime)| json!({ "data": data, "mimeType": mime }))
            .collect();
        out_map.insert("images".into(), Value::Array(arr));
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
