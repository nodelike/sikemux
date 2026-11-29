import { check, sleep } from "k6";
import http from "k6/http";
import { Counter, Rate, Trend } from "k6/metrics";
import ws from "k6/ws";

const API_URL = (__ENV.API_URL || "https://api.sikemux.com").replace(/\/$/, "");
const WS_URL = (
  __ENV.WS_URL || `${API_URL.replace(/^http/, "ws")}/v1/live`
).replace(/\/$/, "");
const APP_ORIGIN = __ENV.APP_ORIGIN || "https://app.sikemux.com";
const BEARER_TOKEN = __ENV.BEARER_TOKEN || "";
const WEB_TOKEN = __ENV.WEB_TOKEN || "";
const SCENARIO = __ENV.SCENARIO || "all";

const REST_RPS = Number(__ENV.REST_RPS || 100);
const REST_DURATION = __ENV.REST_DURATION || "2m";
const LIVE_VUS = Number(__ENV.LIVE_VUS || 500);
const LIVE_RAMP = __ENV.LIVE_RAMP || "30s";
const LIVE_HOLD_SECS = Number(__ENV.LIVE_HOLD_SECS || 60);
const STORM_VUS = Number(__ENV.STORM_VUS || 500);
const STORM_SPREAD = __ENV.STORM_SPREAD || "75s";
const STORM_HOLD_SECS = Number(__ENV.STORM_HOLD_SECS || 20);

const liveHandshakeMs = new Trend("live_handshake_ms", true);
const stormHandshakeMs = new Trend("storm_handshake_ms", true);
const stormRateLimited = new Counter("storm_rate_limited");
const liveOk = new Rate("live_handshake_ok");

const allScenarios = {
  hot_rest: {
    executor: "constant-arrival-rate",
    exec: "hotRest",
    rate: REST_RPS,
    timeUnit: "1s",
    duration: REST_DURATION,
    preAllocatedVUs: Math.min(200, Math.max(20, Math.ceil(REST_RPS / 2))),
    maxVUs: Math.max(200, REST_RPS * 2),
  },
  live_ws: {
    executor: "ramping-vus",
    exec: "liveSocket",
    startVUs: 0,
    stages: [
      { duration: LIVE_RAMP, target: LIVE_VUS },
      { duration: `${LIVE_HOLD_SECS}s`, target: LIVE_VUS },
      { duration: "10s", target: 0 },
    ],
    gracefulRampDown: "10s",
  },
  reconnect_storm: {
    executor: "ramping-vus",
    exec: "reconnectStorm",
    startVUs: 0,
    startTime: SCENARIO === "all" ? "15s" : "0s",
    stages: [
      { duration: STORM_SPREAD, target: STORM_VUS },
      { duration: `${STORM_HOLD_SECS}s`, target: STORM_VUS },
      { duration: "5s", target: 0 },
    ],
    gracefulRampDown: "5s",
  },
};

function selectScenarios() {
  if (SCENARIO === "all") return allScenarios;
  if (allScenarios[SCENARIO]) return { [SCENARIO]: allScenarios[SCENARIO] };
  throw new Error(
    `Unknown SCENARIO=${SCENARIO}; use all, hot_rest, live_ws, or reconnect_storm`,
  );
}

export const options = {
  scenarios: selectScenarios(),
  thresholds: {
    live_handshake_ms: ["p(99)<500"],
    storm_handshake_ms: ["p(99)<500"],
    ws_connecting: ["p(99)<500"],
    "http_req_duration{kind:hot_rest}": ["p(99)<250"],
    http_req_failed: ["rate<0.01"],
  },
};

const MANIFEST_HEADERS = {
  "expo-protocol-version": "1",
  "expo-platform": "android",
  "expo-runtime-version": __ENV.EXPO_RUNTIME_VERSION || "0.2.2",
  "expo-channel-name": __ENV.EXPO_CHANNEL || "stable",
};

export function hotRest() {
  const roll = __ITER % 10;
  let res;
  if (roll < 4) {
    res = http.get(`${API_URL}/v1/network`, { tags: { kind: "hot_rest" } });
    check(res, { "network 200": (r) => r.status === 200 });
  } else if (roll < 8) {
    res = http.get(`${API_URL}/updates/manifest`, {
      headers: MANIFEST_HEADERS,
      tags: { kind: "hot_rest" },
    });
    check(res, {
      "manifest 200/204": (r) => r.status === 200 || r.status === 204,
    });
  } else if (BEARER_TOKEN && roll === 8) {
    res = http.get(`${API_URL}/v1/devices`, {
      headers: { authorization: `Bearer ${BEARER_TOKEN}` },
      tags: { kind: "hot_rest" },
    });
    check(res, { "devices 200": (r) => r.status === 200 });
  } else {
    res = http.get(`${API_URL}/v1/health`, { tags: { kind: "hot_rest" } });
    check(res, { "health 200": (r) => r.status === 200 });
  }
}

function runLive(holdSeconds, metric, trackRateLimit) {
  const started = Date.now();
  let handshook = false;
  const headers = WEB_TOKEN ? { origin: APP_ORIGIN } : {};
  const res = ws.connect(WS_URL, { headers }, (socket) => {
    socket.on("message", (raw) => {
      let msg;
      try {
        msg = JSON.parse(raw);
      } catch {
        return;
      }
      if (msg.type === "challenge") {
        if (WEB_TOKEN) {
          socket.send(
            JSON.stringify({ type: "hello", role: "web", token: WEB_TOKEN }),
          );
        } else if (!handshook) {
          handshook = true;
          metric.add(Date.now() - started);
          liveOk.add(true);
        }
      } else if (msg.type === "ready" && !handshook) {
        handshook = true;
        metric.add(Date.now() - started);
        liveOk.add(true);
      } else if (msg.type === "ping") {
        socket.send(JSON.stringify({ type: "pong" }));
      } else if (msg.type === "bye") {
        socket.close();
      }
    });

    socket.setTimeout(() => {
      socket.close();
    }, holdSeconds * 1000);
  });

  if (trackRateLimit && res && res.status === 429) stormRateLimited.add(1);
  if (!handshook) liveOk.add(false);
  check(res, { "live upgraded 101": (r) => r && r.status === 101 });
}

export function liveSocket() {
  runLive(LIVE_HOLD_SECS, liveHandshakeMs, false);
  sleep(1);
}

export function reconnectStorm() {
  runLive(STORM_HOLD_SECS, stormHandshakeMs, true);
  sleep(1);
}
