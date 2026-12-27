import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { RateLimiter } from "../src/limits.ts";
import {
  acquirePollerLease,
  releasePollerLease,
  renewPollerLease,
} from "../src/triggers/leases.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ALICE = "user_alice";
const BOB = "user_bob";

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  app = testApp(database, new RateLimiter());
});

afterAll(() => drop());

async function hostRequest(
  device: TestDevice,
  method: string,
  path: string,
  payload?: unknown,
) {
  const raw = payload === undefined ? "" : JSON.stringify(payload);
  const auth = hostAuthorization(device, method, path, raw);
  return app.request(path, {
    method,
    headers: {
      authorization: auth,
      ...(payload === undefined ? {} : { "content-type": "application/json" }),
    },
    ...(payload === undefined ? {} : { body: raw }),
  });
}

async function addScopeMember(scopeId: string, userId: string) {
  await database.db
    .insertInto("scope_members")
    .values({
      scope_id: scopeId,
      user_id: userId,
      role: "member",
      added_by: userId,
    })
    .execute();
}

describe("scope poller leases (/v1/triggers/leases)", () => {
  it("grants single-holder lease across competing hosts, bumps fencingEpoch on expiry takeover, and fences out stale holder", async () => {
    const scopeId = `personal:${ALICE}`;
    const pollerKey = "mail:acct_gmail_01";
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");

    const t0 = new Date("2026-12-28T10:00:00.000Z");
    const [resA, resB] = await Promise.all([
      acquirePollerLease(database.db, {
        scopeId,
        pollerKey,
        hostKey: hostA.key,
        ttlMs: 30_000,
        requiredCapabilities: ["mail"],
        hostCapabilities: ["mail", "git"],
        now: t0,
      }),
      acquirePollerLease(database.db, {
        scopeId,
        pollerKey,
        hostKey: hostB.key,
        ttlMs: 30_000,
        requiredCapabilities: ["mail"],
        hostCapabilities: ["mail", "git"],
        now: t0,
      }),
    ]);

    expect([resA.acquired, resB.acquired].sort()).toEqual([false, true]);
    const winner = resA.acquired ? hostA : hostB;
    const loser = resA.acquired ? hostB : hostA;
    const winnerRes = resA.acquired ? resA : resB;
    const loserRes = resA.acquired ? resB : resA;

    expect(winnerRes.lease.holderHostKey).toBe(winner.key);
    expect(winnerRes.lease.fencingEpoch).toBe(1);
    expect(loserRes.lease.holderHostKey).toBe(winner.key);
    expect(loserRes.lease.fencingEpoch).toBe(1);

    // Same holder re-acquiring before expiry keeps fencingEpoch = 1 and extends leaseUntil.
    const t1 = new Date("2026-12-28T10:00:10.000Z");
    const reacquire = await acquirePollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: winner.key,
      ttlMs: 30_000,
      now: t1,
    });
    expect(reacquire.acquired).toBe(true);
    expect(reacquire.lease.fencingEpoch).toBe(1);
    expect(Date.parse(reacquire.lease.leaseUntil)).toBe(t1.getTime() + 30_000);

    // Holder expires deterministically -> competing host takes over with fencingEpoch = 2.
    const tExpired = new Date("2026-12-28T10:00:45.000Z");
    const takeover = await acquirePollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: loser.key,
      ttlMs: 30_000,
      hostCapabilities: ["mail"],
      now: tExpired,
    });
    expect(takeover.acquired).toBe(true);
    expect(takeover.lease.holderHostKey).toBe(loser.key);
    expect(takeover.lease.fencingEpoch).toBe(2);

    // Stale original holder wakes up and attempts renew/release with epoch 1 -> fenced out.
    const staleRenew = await renewPollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: winner.key,
      fencingEpoch: 1,
      now: new Date("2026-12-28T10:00:50.000Z"),
    });
    expect(staleRenew.renewed).toBe(false);
    expect(staleRenew.lease?.holderHostKey).toBe(loser.key);
    expect(staleRenew.lease?.fencingEpoch).toBe(2);

    const staleRelease = await releasePollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: winner.key,
      fencingEpoch: 1,
      now: new Date("2026-12-28T10:00:50.000Z"),
    });
    expect(staleRelease.released).toBe(false);
    expect(staleRelease.fencingEpoch).toBe(2);

    // Active holder renews with epoch 2 -> succeeds.
    const activeRenew = await renewPollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: loser.key,
      fencingEpoch: 2,
      ttlMs: 30_000,
      now: new Date("2026-12-28T10:00:55.000Z"),
    });
    expect(activeRenew.renewed).toBe(true);
    expect(activeRenew.lease?.fencingEpoch).toBe(2);

    // Voluntary release preserves monotonic fencingEpoch, so next acquirer gets epoch 3.
    const activeRelease = await releasePollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: loser.key,
      fencingEpoch: 2,
      now: new Date("2026-12-28T10:01:00.000Z"),
    });
    expect(activeRelease).toEqual({ released: true, fencingEpoch: 2 });

    const nextAcquire = await acquirePollerLease(database.db, {
      scopeId,
      pollerKey,
      hostKey: winner.key,
      ttlMs: 30_000,
      hostCapabilities: ["mail"],
      now: new Date("2026-12-28T10:01:01.000Z"),
    });
    expect(nextAcquire.acquired).toBe(true);
    expect(nextAcquire.lease.holderHostKey).toBe(winner.key);
    expect(nextAcquire.lease.fencingEpoch).toBe(3);
  });

  it("supports HTTP acquire/renew/release across org-agnostic scopes and enforces host auth + capabilities", async () => {
    const scopeId = "space:ops-shared";
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");
    const bobHost = await registered(app, BOB, "host");
    await addScopeMember(scopeId, ALICE);

    // Non-host user session cannot claim poller leases.
    const sessionCall = await app.request("/v1/triggers/leases/acquire", {
      method: "POST",
      headers: {
        authorization: `Bearer ${await sessionToken(ALICE)}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({ scopeId, pollerKey: "ci:nodelike/sikemux:main" }),
    });
    expect(sessionCall.status).toBe(403);

    // Outsider outside scope is rejected.
    const outsider = await hostRequest(
      bobHost,
      "POST",
      "/v1/triggers/leases/acquire",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
      },
    );
    expect(outsider.status).toBe(403);

    // Host missing required capability is rejected.
    const incapable = await hostRequest(
      hostA,
      "POST",
      "/v1/triggers/leases/acquire",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
        requiredCapabilities: ["repo:github.com/nodelike/sikemux"],
        hostCapabilities: ["git"],
      },
    );
    expect(incapable.status).toBe(403);

    // Capable host acquires cleanly.
    const acq = await hostRequest(
      hostA,
      "POST",
      "/v1/triggers/leases/acquire",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
        ttlMs: 30_000,
        requiredCapabilities: ["repo:github.com/nodelike/sikemux"],
        hostCapabilities: ["git", "repo:github.com/nodelike/sikemux"],
      },
    );
    expect(acq.status).toBe(200);
    const acqBody = await body(acq, "PollerLeaseAcquireResult");
    expect(acqBody.acquired).toBe(true);
    expect(acqBody.lease.fencingEpoch).toBe(1);
    expect(acqBody.lease.holderHostKey).toBe(hostA.key);

    // Second host without stored capability is rejected even if it omits requiredCapabilities.
    const incapableSecond = await hostRequest(
      hostB,
      "POST",
      "/v1/triggers/leases/acquire",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
        hostCapabilities: ["git"],
      },
    );
    expect(incapableSecond.status).toBe(403);

    // Active renew over HTTP succeeds.
    const ren = await hostRequest(hostA, "POST", "/v1/triggers/leases/renew", {
      scopeId,
      pollerKey: "ci:nodelike/sikemux:main",
      fencingEpoch: 1,
      ttlMs: 30_000,
    });
    expect(ren.status).toBe(200);
    const renBody = await body(ren, "PollerLeaseRenewResult");
    expect(renBody.renewed).toBe(true);
    expect(renBody.lease?.fencingEpoch).toBe(1);

    // Expire deterministically in Postgres, then hostB takes over with epoch 2.
    await database.db
      .updateTable("scope_poller_leases")
      .set({ lease_until: new Date(Date.now() - 5_000) })
      .where("scope_id", "=", scopeId)
      .where("poller_key", "=", "ci:nodelike/sikemux:main")
      .execute();

    const takeover = await hostRequest(
      hostB,
      "POST",
      "/v1/triggers/leases/acquire",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
        hostCapabilities: ["repo:github.com/nodelike/sikemux"],
      },
    );
    expect(takeover.status).toBe(200);
    const takeoverBody = await body(takeover, "PollerLeaseAcquireResult");
    expect(takeoverBody.acquired).toBe(true);
    expect(takeoverBody.lease.holderHostKey).toBe(hostB.key);
    expect(takeoverBody.lease.fencingEpoch).toBe(2);

    // Release over HTTP succeeds for hostB.
    const rel = await hostRequest(
      hostB,
      "POST",
      "/v1/triggers/leases/release",
      {
        scopeId,
        pollerKey: "ci:nodelike/sikemux:main",
        fencingEpoch: 2,
      },
    );
    expect(rel.status).toBe(200);
    const relBody = await body(rel, "PollerLeaseReleaseResult");
    expect(relBody).toEqual({ released: true, fencingEpoch: 2 });
  });

  it("clears holder_host_key when the holding host device is deleted (ON DELETE SET NULL)", async () => {
    const scopeId = `personal:${ALICE}`;
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");

    const first = await acquirePollerLease(database.db, {
      scopeId,
      pollerKey: "rundeck:exec-42",
      hostKey: hostA.key,
      ttlMs: 60_000,
    });
    expect(first.acquired).toBe(true);

    // Remove retiring host row directly to verify Postgres ON DELETE SET NULL.
    await database.db
      .deleteFrom("devices")
      .where("key", "=", hostA.key)
      .execute();

    // Row survives with holder_host_key = null; surviving host immediately takes over with epoch 2.
    const next = await acquirePollerLease(database.db, {
      scopeId,
      pollerKey: "rundeck:exec-42",
      hostKey: hostB.key,
      ttlMs: 60_000,
    });
    expect(next.acquired).toBe(true);
    expect(next.lease.holderHostKey).toBe(hostB.key);
    expect(next.lease.fencingEpoch).toBe(2);
  });
});
