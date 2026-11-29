# Sikemux Load-Test Harness

Repeatable load tests for the accounts API (`/v1/live`, hot REST routes, deploy reconnect storms) and `iroh-relay` concurrency.

## Pass / Fail Thresholds

| Metric                                                           | Target                 | Where to verify                                                                         |
| ---------------------------------------------------------------- | ---------------------- | --------------------------------------------------------------------------------------- |
| Handshake p99 (`/v1/live` steady, reconnect storm, `iroh-relay`) | `< 500 ms`             | k6 `live_handshake_ms`, `storm_handshake_ms`, `ws_connecting`; `relay-driver` exit code |
| Hot REST p99 (`/v1/network`, `/updates/manifest`, `/v1/health`)  | `< 250 ms`             | k6 `http_req_duration{kind:hot_rest}`                                                   |
| HTTP / handshake failure rate                                    | `< 1%`                 | k6 `http_req_failed`; `relay-driver` `--max-fail-rate 0.01`                             |
| Postgres pool wait                                               | `< 50 ms`              | `pg_stat_activity` wait duration + API logs during storm                                |
| Service cgroup RAM                                               | `< 80%` of `MemoryMax` | `sikemux-api` < 2.4 GiB (of 3 GiB), `sikemux-relay` < 1.2 GiB (of 1.5 GiB)              |

## 1. API & WebSocket Load (`k6`)

Requires [k6](https://k6.io/). Against a local API or dev target:

```bash
# Full suite (hot REST + /v1/live steady + 75s deploy reconnect storm)
API_URL=http://127.0.0.1:4000 \
  k6 run server/bench/load.js

# Hot REST only (200 req/s for 2m)
SCENARIO=hot_rest REST_RPS=200 REST_DURATION=2m \
  API_URL=http://127.0.0.1:4000 \
  k6 run server/bench/load.js

# Deploy reconnect storm (1,500 sockets over 75s spread)
SCENARIO=reconnect_storm STORM_VUS=1500 STORM_SPREAD=75s \
  API_URL=http://127.0.0.1:4000 \
  k6 run server/bench/load.js
```

Optional environment variables:

- `WEB_TOKEN`: Clerk web session JWT so `/v1/live` sockets complete `hello` -> `ready` instead of stopping at `challenge`.
- `BEARER_TOKEN`: Clerk session JWT to include authenticated `GET /v1/devices` calls in `hot_rest`.
- `LIVE_VUS`, `LIVE_RAMP`, `LIVE_HOLD_SECS`: steady-state WebSocket concurrency and hold window.
- `EXPO_RUNTIME_VERSION`, `EXPO_CHANNEL`: headers sent to `GET /updates/manifest`.

## 2. `iroh-relay` Concurrency Driver

Standalone Rust crate (excluded from the root workspace and shipped binaries).

```bash
# 1,000 concurrent relay connections ramped over 10s, held 30s
cargo run --release --manifest-path server/bench/relay-driver/Cargo.toml -- \
  --relay https://relay.sikemux.com/ \
  --clients 1000 \
  --ramp-secs 10 \
  --hold-secs 30 \
  --p99-limit-ms 500
```

Pass `--keys-file <path>` (one 64-char hex Ed25519 secret key per line for registered test devices) when testing against a relay with `access.http` enabled so `/internal/relay-access` admits every client. Without `--keys-file`, ephemeral keys are generated.

## 3. Observing Citadel During a Run

```bash
# Cgroup memory vs MemoryMax (target < 80%)
systemctl show sikemux-api sikemux-relay -p Id,MemoryCurrent,MemoryMax

# Active Postgres sessions & wait times (target pool wait < 50ms)
sudo -u postgres psql -d sikemux -c \
  "select state, wait_event_type, wait_event, count(*), max(extract(epoch from now() - state_change) * 1000)::int as max_ms from pg_stat_activity where application_name = 'sikemux-api' group by 1, 2, 3;"

# iroh-relay live connection & accept metrics
curl -s http://127.0.0.1:9342/metrics | grep -E 'relayserver_(accept|conns|packets)'
```
