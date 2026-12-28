// Runs before a page's own scripts, on top-level documents only, so the calls
// a page makes and what it logs are already recorded by the time an agent asks
// without touching cross-origin subframes (such as payment or reCAPTCHA frames).
// Reading the DOM cannot answer "did that button reach the server, and what
// came back", nor "did the page throw".
(() => {
  try {
    if (window !== window.top) return;
  } catch {
    return;
  }
  if (window.__sikemuxNet) return;
  const MAX_ENTRIES = 120;
  const MAX_BODY = 4000;
  // A body is only worth keeping when it is text an agent can read.
  const TEXTUAL =
    /^(?:text\/|application\/(?:json|xml|javascript|x-www-form-urlencoded|[\w.+-]*\+json))/i;

  const entries = [];
  let sequence = 0;

  const at = () => Math.round(performance.now());
  const clip = (text) =>
    text.length > MAX_BODY ? `${text.slice(0, MAX_BODY)}…` : text;
  const add = (entry) => {
    entries.push(entry);
    if (entries.length > MAX_ENTRIES) entries.shift();
    return entry;
  };
  const begin = (kind, method, url) =>
    add({
      id: ++sequence,
      kind,
      method: String(method || "GET").toUpperCase(),
      url: scrubUrl(String(url)),
      startedAt: at(),
      status: null,
      statusText: "",
      contentType: "",
      durationMs: null,
      requestBody: null,
      body: null,
      error: null,
    });
  const finish = (entry) => {
    entry.durationMs = at() - entry.startedAt;
  };
  const headerOf = (headers, name) => {
    if (!headers) return null;
    try {
      if (typeof headers.get === "function") return headers.get(name);
      const pairs = Array.isArray(headers) ? headers : Object.entries(headers);
      const pair = pairs.find(([key]) => String(key).toLowerCase() === name);
      return pair ? String(pair[1]) : null;
    } catch {
      return null;
    }
  };
  // Framework data requests look like any other fetch, so name the common ones.
  const frameworkOf = (url, headers) => {
    if (headerOf(headers, "next-action")) return "next server action";
    if (/[?&]_rsc=/.test(url) || headerOf(headers, "rsc") === "1")
      return "next rsc";
    if (/\/_next\/data\//.test(url)) return "next data";
    return null;
  };
  const label = (entry, headers) => {
    const framework = frameworkOf(entry.url, headers);
    if (framework) entry.framework = framework;
  };
  const failure = (error) =>
    error && error.name && error.message
      ? `${error.name}: ${error.message}`
      : String((error && error.message) || error);
  const SENSITIVE_SEGMENT_RE =
    /^(?:pass(?:word|wd|phrase|code)?|pwd|pw|secret)$/i;
  const isSensitiveKey = (key) => {
    const raw = String(key || "");
    if (!raw) return false;
    if (/(?:password|passwd|passphrase|secret)/i.test(raw)) return true;
    const parts = raw
      .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
      .split(/[^a-zA-Z0-9]+/)
      .filter(Boolean);
    return parts.some((part) => SENSITIVE_SEGMENT_RE.test(part));
  };
  const trackedPasswordInputs = new Set();
  const isPasswordField = (el) => {
    if (!el || el.tagName !== "INPUT") return false;
    if (el.type === "password") return true;
    const rawType = (el.getAttribute && el.getAttribute("type")) || "";
    if (rawType.toLowerCase() === "password") return true;
    const ac = ((el.getAttribute && el.getAttribute("autocomplete")) || "").toLowerCase();
    return /\b(?:current|new)-password\b/.test(ac);
  };
  if (typeof document !== "undefined" && document && typeof document.addEventListener === "function") {
    for (const evt of ["focusin", "input", "change"]) {
      document.addEventListener(
        evt,
        (event) => {
          const target = event && event.composedPath ? event.composedPath()[0] : event && event.target;
          if (isPasswordField(target)) trackedPasswordInputs.add(target);
        },
        { capture: true, passive: true },
      );
    }
  }
  const collectLivePasswordTokens = () => {
    const tokens = [];
    const seen = new Set();
    const addRaw = (val) => {
      if (typeof val !== "string" || val.length < 4 || seen.has(val)) return;
      seen.add(val);
      tokens.push(val);
      try {
        const uri = encodeURIComponent(val);
        if (uri !== val && !seen.has(uri)) {
          seen.add(uri);
          tokens.push(uri);
        }
      } catch {}
      try {
        if (typeof URLSearchParams === "function") {
          const form = new URLSearchParams([["x", val]]).toString().slice(2);
          if (form !== val && !seen.has(form)) {
            seen.add(form);
            tokens.push(form);
          }
        }
      } catch {}
      try {
        const jsonInner = JSON.stringify(val).slice(1, -1);
        if (jsonInner !== val && !seen.has(jsonInner)) {
          seen.add(jsonInner);
          tokens.push(jsonInner);
        }
      } catch {}
    };
    for (const el of Array.from(trackedPasswordInputs)) {
      if (el && el.isConnected === false) {
        trackedPasswordInputs.delete(el);
        continue;
      }
      if (el && typeof el.value === "string") addRaw(el.value);
    }
    if (typeof document !== "undefined" && document && typeof document.querySelectorAll === "function") {
      try {
        for (const el of document.querySelectorAll('input[type="password"], input[autocomplete*="password"]')) {
          trackedPasswordInputs.add(el);
          if (typeof el.value === "string") addRaw(el.value);
        }
      } catch {}
    }
    tokens.sort((a, b) => b.length - a.length);
    return tokens;
  };
  const scrubLivePasswords = (text) => {
    if (typeof text !== "string" || !text) return text;
    const tokens = collectLivePasswordTokens();
    if (!tokens.length) return text;
    let out = text;
    for (const tok of tokens) {
      if (out.includes(tok)) out = out.split(tok).join("••••••••");
    }
    return out;
  };
  const scrubQueryString = (qs) => {
    if (!qs || typeof URLSearchParams !== "function") return qs;
    try {
      const params = new URLSearchParams(qs);
      let changed = false;
      for (const key of Array.from(params.keys())) {
        if (isSensitiveKey(key)) {
          const vals = params.getAll(key);
          if (vals.some((v) => v.length > 0)) {
            params.set(key, "••••••••");
            changed = true;
          }
        }
      }
      return changed ? params.toString() : qs;
    } catch {
      return qs;
    }
  };
  const scrubUrl = (rawUrl) => {
    let out = String(rawUrl || "");
    const qIdx = out.indexOf("?");
    if (qIdx >= 0) {
      const hIdx = out.indexOf("#", qIdx);
      const base = out.slice(0, qIdx);
      const query = hIdx >= 0 ? out.slice(qIdx + 1, hIdx) : out.slice(qIdx + 1);
      const hash = hIdx >= 0 ? out.slice(hIdx) : "";
      const scrubbed = scrubQueryString(query);
      if (scrubbed !== query) out = `${base}?${scrubbed}${hash}`;
    }
    return scrubLivePasswords(out);
  };
  const scrubJsonValue = (val) => {
    if (Array.isArray(val)) return val.map(scrubJsonValue);
    if (val && typeof val === "object") {
      const out = {};
      for (const [k, v] of Object.entries(val)) {
        out[k] = isSensitiveKey(k) && typeof v === "string" && v.length > 0
          ? "••••••••"
          : scrubJsonValue(v);
      }
      return out;
    }
    return val;
  };
  const scrubBodyText = (raw) => {
    const text = String(raw);
    const trimmed = text.trim();
    if (!trimmed) return text;
    let out = text;
    if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
      try {
        out = JSON.stringify(scrubJsonValue(JSON.parse(trimmed)));
      } catch {}
    } else if (trimmed.includes("=")) {
      const scrubbed = scrubQueryString(text);
      if (scrubbed !== text) out = scrubbed;
    }
    return scrubLivePasswords(out);
  };
  const describeRequest = (body) => {
    if (body == null) return null;
    if (typeof body === "string") return clip(scrubBodyText(body));
    if (body instanceof URLSearchParams) return clip(scrubBodyText(body.toString()));
    return `[${body.constructor ? body.constructor.name : typeof body}]`;
  };

  const nativeFetch = window.fetch;
  if (typeof nativeFetch === "function") {
    window.fetch = function (input, init) {
      const request =
        typeof input === "object" && input !== null && "url" in input
          ? input
          : null;
      const method =
        (init && init.method) || (request && request.method) || "GET";
      const address = (request && request.url) || input;
      const entry = begin("fetch", method, address);
      entry.requestBody = describeRequest(init && init.body);
      label(entry, (init && init.headers) || (request && request.headers));
      return nativeFetch.apply(this, arguments).then(
        (response) => {
          finish(entry);
          entry.status = response.status;
          entry.statusText = response.statusText || "";
          entry.contentType = response.headers.get("content-type") || "";
          if (TEXTUAL.test(entry.contentType)) {
            response
              .clone()
              .text()
              .then((text) => {
                entry.body = clip(scrubBodyText(text));
              })
              .catch(() => {});
          }
          return response;
        },
        (error) => {
          finish(entry);
          entry.error = failure(error);
          throw error;
        },
      );
    };
  }

  if (window.XMLHttpRequest && window.XMLHttpRequest.prototype) {
    const calls = new WeakMap();
    const open = window.XMLHttpRequest.prototype.open;
    const send = window.XMLHttpRequest.prototype.send;
    const setRequestHeader = window.XMLHttpRequest.prototype.setRequestHeader;
    const abort = window.XMLHttpRequest.prototype.abort;
    window.XMLHttpRequest.prototype.open = function (method, url) {
      calls.set(this, { method, url, headers: {} });
      return open.apply(this, arguments);
    };
    window.XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
      const call = calls.get(this);
      if (call) call.headers[name] = value;
      return setRequestHeader.apply(this, arguments);
    };
    window.XMLHttpRequest.prototype.abort = function () {
      calls.delete(this);
      return abort.apply(this, arguments);
    };
    window.XMLHttpRequest.prototype.send = function (body) {
      const call = calls.get(this);
      if (call) {
        const entry = begin("xhr", call.method, call.url);
        entry.requestBody = describeRequest(body);
        label(entry, call.headers);
        let ended = "the request did not complete";
        this.addEventListener("error", () => {
          ended = "network error";
        });
        this.addEventListener("abort", () => {
          ended = "aborted";
        });
        this.addEventListener("timeout", () => {
          ended = "timed out";
        });
        this.addEventListener("loadend", () => {
          finish(entry);
          entry.status = this.status;
          entry.statusText = this.statusText || "";
          try {
            entry.contentType = this.getResponseHeader("content-type") || "";
          } catch {
            entry.contentType = "";
          }
          if (this.status === 0) entry.error = ended;
          try {
            if (this.responseType === "" || this.responseType === "text")
              entry.body = clip(scrubBodyText(String(this.responseText)));
            else if (this.responseType === "json")
              entry.body = clip(scrubBodyText(JSON.stringify(this.response)));
          } catch {
            entry.body = null;
          }
        });
      }
      return send.apply(this, arguments);
    };
  }

  Object.defineProperty(window, "__sikemuxNet", {
    value: Object.freeze({ entries: () => entries }),
    writable: false,
    configurable: false,
  });
})();

(() => {
  try {
    if (window !== window.top) return;
  } catch {
    return;
  }
  if (window.__sikemuxConsole) return;
  const MAX_ENTRIES = 200;
  const MAX_TEXT = 2000;
  const entries = [];

  const clip = (text) =>
    text.length > MAX_TEXT ? `${text.slice(0, MAX_TEXT)}…` : text;
  const describe = (value) => {
    if (typeof value === "string") return value;
    // WebKit's stack lists only the frames, never the message.
    if (value instanceof Error)
      return [`${value.name}: ${value.message}`, value.stack]
        .filter(Boolean)
        .join("\n");
    if (typeof Node === "function" && value instanceof Node)
      return `<${(value.nodeName || "node").toLowerCase()}>`;
    try {
      const json = JSON.stringify(value);
      return json === undefined ? String(value) : json;
    } catch {
      return String(value);
    }
  };
  const add = (level, parts) => {
    entries.push({
      level,
      at: Math.round(performance.now()),
      text: clip(parts.map(describe).join(" ")),
    });
    if (entries.length > MAX_ENTRIES) entries.shift();
  };

  for (const level of ["log", "info", "warn", "error", "debug"]) {
    const original = console[level];
    if (typeof original !== "function") continue;
    console[level] = function (...parts) {
      add(level, parts);
      return original.apply(this, parts);
    };
  }
  window.addEventListener("error", (event) => {
    // WebKit hides errors from another origin or script world behind this
    // bare message, and the agent's own tools raise it after every action.
    const muted =
      !event.error && !event.filename && event.message === "Script error.";
    if (muted) return;
    if (event.error || event.message)
      add("uncaught", [event.error || event.message]);
  });
  window.addEventListener("unhandledrejection", (event) => {
    add("unhandled rejection", [event.reason]);
  });

  Object.defineProperty(window, "__sikemuxConsole", {
    value: Object.freeze({ entries: () => entries }),
    writable: false,
    configurable: false,
  });
})();
