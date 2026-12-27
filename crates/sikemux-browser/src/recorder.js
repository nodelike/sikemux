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
      url: String(url),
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
  const SENSITIVE_FIELD_RE =
    /^(?:password|passwd|passphrase|current_?password|new_?password|confirm_?password|old_?password|user_?password|login_?password)$/i;
  const scrubJsonValue = (val) => {
    if (Array.isArray(val)) return val.map(scrubJsonValue);
    if (val && typeof val === "object") {
      const out = {};
      for (const [k, v] of Object.entries(val)) {
        out[k] = SENSITIVE_FIELD_RE.test(k) && typeof v === "string" && v.length > 0
          ? "••••••••"
          : scrubJsonValue(v);
      }
      return out;
    }
    return val;
  };
  const scrubRequestText = (raw) => {
    const trimmed = raw.trim();
    if (!trimmed) return raw;
    if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
      try {
        return JSON.stringify(scrubJsonValue(JSON.parse(trimmed)));
      } catch {}
    }
    if (trimmed.includes("=")) {
      try {
        const params = new URLSearchParams(raw);
        let changed = false;
        for (const key of Array.from(params.keys())) {
          if (SENSITIVE_FIELD_RE.test(key)) {
            const vals = params.getAll(key);
            if (vals.some((v) => v.length > 0)) {
              params.set(key, "••••••••");
              changed = true;
            }
          }
        }
        if (changed) return params.toString();
      } catch {}
    }
    return raw;
  };
  const describeRequest = (body) => {
    if (body == null) return null;
    if (typeof body === "string") return clip(scrubRequestText(body));
    if (body instanceof URLSearchParams) return clip(scrubRequestText(body.toString()));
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
                entry.body = clip(text);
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
              entry.body = clip(String(this.responseText));
            else if (this.responseType === "json")
              entry.body = clip(JSON.stringify(this.response));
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
