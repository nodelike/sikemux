import { randomBytes } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import type { HookServerMessage } from "@sikemux/protocol";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "vitest";
import WebSocket from "ws";

import type { Database } from "../src/db.ts";
import { hooksMessage } from "../src/devices/signature.ts";
import { HookHosts } from "../src/hooks/hosts.ts";
import { attachHooks, type Hooks } from "../src/hooks/server.ts";
import { RateLimiter } from "../src/limits.ts";
import {
  computeNextFireAt,
  evaluateMisfire,
} from "../src/triggers/schedule.ts";
import {
  notifyWaitingCapabilities,
  purgeTriggerDeliveries,
  reclaimExpiredTriggerLeases,
  tickScopeTriggers,
} from "../src/triggers/ticker.ts";
import {
  caller,
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  signText,
  type TestDevice,
} from "./accounts.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken, verifier } from "./tokens.ts";

const ALICE = "user_alice";
const BOB = "user_bob";

let database: Database;
let drop: () => Promise<void>;
let hookHosts: HookHosts;
let app: ReturnType<typeof testApp>;
let server: Server;
let hooksServer: Hooks;
const openSockets: WebSocket[] = [];

function fakeSealedSpec(tag = "sealed"): string {
  return Buffer.concat([Buffer.from(`ct:${tag}:`), randomBytes(32)]).toString(
    "base64",
  );
}

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  hookHosts = new HookHosts();
  app = testApp(database, new RateLimiter(), { hookHosts });
});

afterEach(async () => {
  for (const ws of openSockets.splice(0)) {
    ws.terminate();
  }
  if (server?.listening) {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
  if (hooksServer) {
    await hooksServer.stop();
  }
});

afterAll(() => drop());

async function startHooksServer(leaseMs = 200) {
  server = createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  hooksServer = attachHooks(server, {
    database,
    verifier,
    limiter: new RateLimiter(),
    log,
    hosts: hookHosts,
    options: { leaseMs, firstRetryMs: 40, lastRetryMs: 200 },
  });
}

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

async function connectHost(
  device: TestDevice,
  helloOpts: {
    scopeIds?: string[];
    capabilities?: string[];
    priority?: number;
  } = {},
) {
  const { port } = server.address() as AddressInfo;
  const socket = new WebSocket(`ws://127.0.0.1:${port}/v1/hooks/live`);
  openSockets.push(socket);
  const waiting: ((message: HookServerMessage) => void)[] = [];
  const unread: HookServerMessage[] = [];
  socket.on("message", (data) => {
    const message = JSON.parse(data.toString()) as HookServerMessage;
    const take = waiting.shift();
    if (take) take(message);
    else unread.push(message);
  });
  const closed = new Promise<number>((resolve) => socket.on("close", resolve));
  const next = (timeoutMs = 3000) => {
    const message = unread.shift();
    if (message) return Promise.resolve(message);
    return new Promise<HookServerMessage>((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = waiting.indexOf(onMessage);
        if (idx >= 0) waiting.splice(idx, 1);
        reject(
          new Error(`Timed out waiting for HookServerMessage (${timeoutMs}ms)`),
        );
      }, timeoutMs);
      const onMessage = (msg: HookServerMessage) => {
        clearTimeout(timer);
        resolve(msg);
      };
      waiting.push(onMessage);
    });
  };
  const send = (message: object) => socket.send(JSON.stringify(message));

  const challenge = await next();
  expect(challenge.type).toBe("challenge");
  if (challenge.type !== "challenge") throw new Error("expected challenge");

  send({
    type: "hello",
    role: "host",
    key: device.key,
    signature: signText(device, hooksMessage(challenge.nonce, device.key)),
    ...(helloOpts.scopeIds !== undefined
      ? { scopeIds: helloOpts.scopeIds }
      : {}),
    ...(helloOpts.capabilities !== undefined
      ? { capabilities: helloOpts.capabilities }
      : {}),
    ...(helloOpts.priority !== undefined
      ? { priority: helloOpts.priority }
      : {}),
  });

  const ready = await next();
  expect(ready.type).toBe("ready");

  return {
    socket,
    closed,
    next,
    send,
    close: () => socket.close(),
  };
}

describe("Cloud Triggers Phase 2: schedules, E2EE registry & capability failover", () => {
  it("supports org-agnostic scopes CRUD, enforces scope auth & IANA timezone, and preserves trigger on host delete", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const hostBob = await registered(app, BOB, "host");

    const scopes = [
      `personal:${ALICE}`,
      "org:acme",
      "space:design-ops",
      "project:proj_123",
    ];
    for (const s of scopes.slice(1)) {
      await addScopeMember(s, ALICE);
    }

    // Rejects invalid timezones ("Host", numeric offset, unknown IANA)
    for (const badTz of ["Host", "+05:30", "Mars/Olympus"]) {
      const bad = await hostRequest(
        hostAlice,
        "PUT",
        "/v1/triggers/trg_bad_tz",
        {
          scopeId: scopes[0],
          kind: "daily",
          scheduleSpec: { minute: 570 },
          timezone: badTz,
          targetKind: "chief",
          epoch: 1,
          sealedSpec: fakeSealedSpec("bad"),
        },
      );
      expect(bad.status).toBe(400);
    }

    // Create one trigger in each scope family (personal, org, space, project)
    for (let i = 0; i < scopes.length; i++) {
      const scopeId = scopes[i];
      const sealed = fakeSealedSpec(`scope-${i}`);
      const res = await hostRequest(
        hostAlice,
        "PUT",
        `/v1/triggers/trg_scope_${i}`,
        {
          scopeId,
          kind: "daily",
          scheduleSpec: { minute: 570, weekdays: [1, 2, 3, 4, 5] },
          timezone: "Asia/Kolkata",
          misfirePolicy: "fire_once",
          requiredCapabilities: ["browser"],
          preferredHostKey: hostAlice.key,
          targetKind: "board",
          epoch: 1,
          sealedSpec: sealed,
        },
      );
      expect(res.status).toBe(201);
      const created = await body(res, "ScopeTrigger");
      expect(created.scopeId).toBe(scopeId);
      expect(created.timezone).toBe("Asia/Kolkata");
      expect(created.sealedSpec).toBe(sealed);
      expect(created.nextFireAt).toBeTruthy();

      // Updating the same trigger returns 200
      const updatedRes = await hostRequest(
        hostAlice,
        "PUT",
        `/v1/triggers/trg_scope_${i}`,
        {
          scopeId,
          kind: "daily",
          scheduleSpec: { minute: 570, weekdays: [1, 2, 3, 4, 5] },
          timezone: "Asia/Kolkata",
          misfirePolicy: "fire_once",
          requiredCapabilities: ["browser"],
          preferredHostKey: hostAlice.key,
          targetKind: "board",
          epoch: 1,
          sealedSpec: sealed,
        },
      );
      expect(updatedRes.status).toBe(200);
    }

    // Bob is not in Alice's scopes -> 403 on list, 404 on GET (no ID existence oracle)
    const bobList = await hostRequest(
      hostBob,
      "GET",
      `/v1/triggers?scopeId=${encodeURIComponent("space:design-ops")}`,
    );
    expect(bobList.status).toBe(403);
    const bobGet = await hostRequest(
      hostBob,
      "GET",
      "/v1/triggers/trg_scope_2",
    );
    expect(bobGet.status).toBe(404);

    // Deleting hostAlice clears preferred_host_key (ON DELETE SET NULL) without deleting the trigger
    const delDevice = await caller(app)(
      `/v1/devices/${hostAlice.key}`,
      await sessionToken(ALICE),
      { method: "DELETE" },
    );
    expect(delDevice.status).toBe(204);

    const afterDeviceDelete = await database.db
      .selectFrom("scope_triggers")
      .select(["trigger_id", "preferred_host_key", "deleted_at"])
      .where("trigger_id", "=", "trg_scope_0")
      .executeTakeFirst();
    expect(afterDeviceDelete).toEqual({
      trigger_id: "trg_scope_0",
      preferred_host_key: null,
      deleted_at: null,
    });

    // Soft-delete via session token cancels pending deliveries
    await database.db
      .insertInto("trigger_deliveries")
      .values({
        scope_id: "org:acme",
        trigger_id: "trg_scope_1",
        idempotency_key: "sched:trg_scope_1:1000",
        due_at: new Date(),
        status: "queued",
        required_capabilities: [],
        expires_at: new Date(Date.now() + 3600_000),
      })
      .execute();

    const delTrig = await caller(app)(
      "/v1/triggers/trg_scope_1",
      await sessionToken(ALICE),
      { method: "DELETE" },
    );
    expect(delTrig.status).toBe(204);

    const remainingPending = await database.db
      .selectFrom("trigger_deliveries")
      .selectAll()
      .where("trigger_id", "=", "trg_scope_1")
      .where("status", "in", ["queued", "waiting_capability"])
      .execute();
    expect(remainingPending).toHaveLength(0);
  });

  it("handles explicit IANA timezones including DST spring-forward, fall-back, and half-hour offsets", () => {
    const mustMs = (value: number | null): number => {
      expect(value).not.toBeNull();
      if (value === null) throw new Error("expected timestamp");
      return value;
    };

    // Asia/Kolkata (+05:30): 09:30 IST = 04:00 UTC
    const istNext = mustMs(
      computeNextFireAt(
        "daily",
        { minute: 9 * 60 + 30 },
        "Asia/Kolkata",
        Date.parse("2026-06-10T03:00:00.000Z"),
      ),
    );
    expect(new Date(istNext).toISOString()).toBe("2026-06-10T04:00:00.000Z");

    // America/New_York spring-forward on 2026-03-08 (02:00 EST -> 03:00 EDT).
    // 02:30 local does not exist; must resolve strictly after the gap and advance cleanly.
    const beforeSpring = Date.parse("2026-03-08T06:00:00.000Z"); // 01:00 EST
    const springFire = mustMs(
      computeNextFireAt(
        "daily",
        { minute: 2 * 60 + 30 },
        "America/New_York",
        beforeSpring,
      ),
    );
    expect(springFire).toBeGreaterThan(beforeSpring);
    const afterSpringFire = mustMs(
      computeNextFireAt(
        "daily",
        { minute: 2 * 60 + 30 },
        "America/New_York",
        springFire,
      ),
    );
    expect(new Date(afterSpringFire).toISOString()).toBe(
      "2026-03-09T06:30:00.000Z",
    ); // 02:30 EDT

    // America/New_York fall-back on 2026-11-01 (02:00 EDT -> 01:00 EST).
    // 01:30 occurs twice; must fire once and then advance to 2026-11-02 01:30 EST (06:30Z).
    const beforeFall = Date.parse("2026-11-01T04:30:00.000Z"); // 00:30 EDT
    const fallFire = mustMs(
      computeNextFireAt(
        "daily",
        { minute: 1 * 60 + 30 },
        "America/New_York",
        beforeFall,
      ),
    );
    expect(new Date(fallFire).toISOString()).toBe("2026-11-01T05:30:00.000Z"); // first 01:30 EDT
    const afterFallFire = mustMs(
      computeNextFireAt(
        "daily",
        { minute: 1 * 60 + 30 },
        "America/New_York",
        fallFire,
      ),
    );
    expect(new Date(afterFallFire).toISOString()).toBe(
      "2026-11-02T06:30:00.000Z",
    ); // next day 01:30 EST
  });

  it("enforces fire_once, skip, and catch_up_bounded misfire policies accurately", () => {
    const mustMs = (value: number | null): number => {
      expect(value).not.toBeNull();
      if (value === null) throw new Error("expected timestamp");
      return value;
    };
    const startDueMs = Date.parse("2026-06-10T10:00:00.000Z");
    const nowMs = Date.parse("2026-06-10T10:03:30.000Z"); // 4 slots due: 10:00, 10:01, 10:02, 10:03
    const scheduleSpec = { seconds: 60, anchorMs: startDueMs };

    const fireOnce = evaluateMisfire(
      {
        kind: "every",
        scheduleSpec,
        timezone: "UTC",
        misfirePolicy: "fire_once",
        nextFireAtMs: startDueMs,
      },
      nowMs,
      { maxCatchUp: 5 },
    );
    expect(fireOnce.dueSlotsMs.map((ms) => new Date(ms).toISOString())).toEqual(
      ["2026-06-10T10:03:00.000Z"],
    );
    expect(new Date(mustMs(fireOnce.nextFireAtMs)).toISOString()).toBe(
      "2026-06-10T10:04:00.000Z",
    );

    const skipped = evaluateMisfire(
      {
        kind: "every",
        scheduleSpec,
        timezone: "UTC",
        misfirePolicy: "skip",
        nextFireAtMs: startDueMs,
      },
      nowMs,
      { maxCatchUp: 5, skipGraceMs: 10_000 },
    );
    expect(skipped.dueSlotsMs).toHaveLength(0);
    expect(new Date(mustMs(skipped.nextFireAtMs)).toISOString()).toBe(
      "2026-06-10T10:04:00.000Z",
    );

    const bounded = evaluateMisfire(
      {
        kind: "every",
        scheduleSpec,
        timezone: "UTC",
        misfirePolicy: "catch_up_bounded",
        nextFireAtMs: startDueMs,
      },
      nowMs,
      { maxCatchUp: 3 },
    );
    expect(bounded.dueSlotsMs.map((ms) => new Date(ms).toISOString())).toEqual([
      "2026-06-10T10:01:00.000Z",
      "2026-06-10T10:02:00.000Z",
      "2026-06-10T10:03:00.000Z",
    ]);
    expect(new Date(mustMs(bounded.nextFireAtMs)).toISOString()).toBe(
      "2026-06-10T10:04:00.000Z",
    );
  });

  it("ticker uses FOR UPDATE SKIP LOCKED and deterministic idempotency_key under concurrency", async () => {
    await registered(app, ALICE, "host");
    const scopeId = `personal:${ALICE}`;
    const dueAt = new Date("2026-06-10T12:00:00.000Z");
    const now = new Date("2026-06-10T12:00:10.000Z");

    await database.db
      .insertInto("scope_triggers")
      .values({
        trigger_id: "trg_concurrent",
        scope_id: scopeId,
        user_id: ALICE,
        kind: "every",
        schedule_spec: { seconds: 300, anchorMs: dueAt.getTime() },
        timezone: "UTC",
        next_fire_at: dueAt,
        misfire_policy: "fire_once",
        required_capabilities: [],
        preferred_host_key: null,
        target_kind: "chief",
        epoch: 1,
        sealed_spec: Buffer.from(fakeSealedSpec("concurrent"), "base64"),
        enabled: true,
      })
      .execute();

    // Run two stateless ticker instances concurrently against the same Postgres DB.
    const [r1, r2] = await Promise.all([
      tickScopeTriggers(database.db, hookHosts, log, { now }),
      tickScopeTriggers(database.db, hookHosts, log, { now }),
    ]);

    expect(
      r1.enqueuedDeliveries +
        r2.enqueuedDeliveries +
        r1.waitingDeliveries +
        r2.waitingDeliveries,
    ).toBe(1);
    const deliveries = await database.db
      .selectFrom("trigger_deliveries")
      .selectAll()
      .where("trigger_id", "=", "trg_concurrent")
      .execute();
    expect(deliveries).toHaveLength(1);
    expect(deliveries[0]?.idempotency_key).toBe(
      `sched:trg_concurrent:${dueAt.getTime()}`,
    );

    // Manually rewind next_fire_at to the same dueAt and re-tick: ON CONFLICT DO NOTHING prevents double-fire!
    await database.db
      .updateTable("scope_triggers")
      .set({ next_fire_at: dueAt })
      .where("trigger_id", "=", "trg_concurrent")
      .execute();
    const r3 = await tickScopeTriggers(database.db, hookHosts, log, { now });
    expect(r3.enqueuedDeliveries + r3.waitingDeliveries).toBe(0);
    const afterRewind = await database.db
      .selectFrom("trigger_deliveries")
      .selectAll()
      .where("trigger_id", "=", "trg_concurrent")
      .execute();
    expect(afterRewind).toHaveLength(1);
  });

  it("delivers scheduled trigger with capability failover, enforces fencing epoch, and releases on disconnect", async () => {
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");
    const scopeId = `personal:${ALICE}`;
    const sealed = fakeSealedSpec("failover");
    const dueAt = new Date(Date.now() - 1000);

    await database.db
      .insertInto("scope_triggers")
      .values({
        trigger_id: "trg_failover",
        scope_id: scopeId,
        user_id: ALICE,
        kind: "once",
        schedule_spec: { atMs: dueAt.getTime() },
        timezone: "UTC",
        next_fire_at: dueAt,
        misfire_policy: "fire_once",
        required_capabilities: ["browser"],
        preferred_host_key: hostA.key,
        target_kind: "chat",
        epoch: 2,
        sealed_spec: Buffer.from(sealed, "base64"),
        enabled: true,
      })
      .execute();

    // Start live socket with a generous lease so CI jitter never expires active leases early,
    // and connect hostB (capable) while preferred hostA is offline.
    await startHooksServer(2_000);
    const connB = await connectHost(hostB, {
      scopeIds: [scopeId],
      capabilities: ["browser", "shell"],
    });

    const tick = await tickScopeTriggers(database.db, hookHosts, log);
    expect(tick.enqueuedDeliveries).toBe(1);

    // hostB claims delivery immediately because preferred hostA is offline!
    const msgB = await connB.next();
    expect(msgB.type).toBe("trigger_delivery");
    if (msgB.type !== "trigger_delivery")
      throw new Error("expected trigger_delivery");
    expect(msgB.delivery.triggerId).toBe("trg_failover");
    expect(msgB.delivery.scopeId).toBe(scopeId);
    expect(msgB.delivery.sealedSpec).toBe(sealed);
    expect(msgB.delivery.epoch).toBe(2);
    expect(msgB.delivery.fencingEpoch).toBe(1);
    const deliveryId = msgB.delivery.id;

    // Connect hostA while hostB's lease is still live so hostA does not claim on connect,
    // then expire hostB's lease and verify reclaimExpiredTriggerLeases hands off to hostA at fencingEpoch 2.
    const connA = await connectHost(hostA, {
      scopeIds: [scopeId],
      capabilities: ["browser"],
    });
    await database.db
      .updateTable("trigger_deliveries")
      .set({ lease_until: new Date(Date.now() - 1_000) })
      .where("id", "=", deliveryId)
      .execute();
    const reclaimed = await reclaimExpiredTriggerLeases(
      database.db,
      hookHosts,
      log,
    );
    expect(reclaimed).toBe(1);

    const msgA = await connA.next();
    expect(msgA.type).toBe("trigger_delivery");
    if (msgA.type !== "trigger_delivery")
      throw new Error("expected trigger_delivery");
    expect(msgA.delivery.id).toBe(deliveryId);
    expect(msgA.delivery.fencingEpoch).toBe(2);

    // Stale ACK from hostB with fencingEpoch=1 MUST be ignored (delivery stays leased to hostA).
    connB.send({
      type: "trigger_done",
      id: deliveryId,
      handled: true,
      fencingEpoch: 1,
    });
    await new Promise((r) => setTimeout(r, 60));
    const stillLeased = await database.db
      .selectFrom("trigger_deliveries")
      .select(["status", "lease_holder_host_key", "fencing_epoch"])
      .where("id", "=", deliveryId)
      .executeTakeFirst();
    expect(stillLeased?.status).toBe("leased");
    expect(stillLeased?.lease_holder_host_key).toBe(hostA.key);
    expect(stillLeased?.fencing_epoch).toBe(2);

    // Disconnect hostA without ACKing -> delivery immediately releases to hostB at fencingEpoch 3!
    connA.close();
    await connA.closed;
    const msgBRetry = await connB.next();
    expect(msgBRetry.type).toBe("trigger_delivery");
    if (msgBRetry.type !== "trigger_delivery")
      throw new Error("expected retry delivery");
    expect(msgBRetry.delivery.id).toBe(deliveryId);
    expect(msgBRetry.delivery.fencingEpoch).toBe(3);

    // Valid ACK from hostB with fencingEpoch=3 marks delivery acked.
    connB.send({
      type: "trigger_done",
      id: deliveryId,
      handled: true,
      fencingEpoch: 3,
    });
    await new Promise((r) => setTimeout(r, 60));
    const finalRow = await database.db
      .selectFrom("trigger_deliveries")
      .select(["status", "fencing_epoch"])
      .where("id", "=", deliveryId)
      .executeTakeFirst();
    expect(finalRow?.status).toBe("acked");
    expect(finalRow?.fencing_epoch).toBe(3);

    await purgeTriggerDeliveries(
      database.db,
      log,
      new Date(Date.now() + 8 * 24 * 60 * 60 * 1000),
    );
    const afterPurge = await database.db
      .selectFrom("trigger_deliveries")
      .selectAll()
      .where("id", "=", deliveryId)
      .execute();
    expect(afterPurge).toHaveLength(0);
  });

  it("transitions to waiting_capability with rate-limited notification and delivers once a capable host connects", async () => {
    const hostLimited = await registered(app, ALICE, "host");
    const hostCapable = await registered(app, ALICE, "host");
    const scopeId = `personal:${ALICE}`;
    const dueAt = new Date(Date.now() - 1000);

    await database.db
      .insertInto("scope_triggers")
      .values({
        trigger_id: "trg_needs_vault",
        scope_id: scopeId,
        user_id: ALICE,
        kind: "once",
        schedule_spec: { atMs: dueAt.getTime() },
        timezone: "UTC",
        next_fire_at: dueAt,
        misfire_policy: "fire_once",
        required_capabilities: ["vault", "browser"],
        preferred_host_key: null,
        target_kind: "chief",
        epoch: 1,
        sealed_spec: Buffer.from(fakeSealedSpec("vault"), "base64"),
        enabled: true,
      })
      .execute();

    await startHooksServer(500);
    // Connect a host that lacks ["vault", "browser"].
    const connLimited = await connectHost(hostLimited, {
      scopeIds: [scopeId],
      capabilities: ["shell"],
    });

    const tick = await tickScopeTriggers(database.db, hookHosts, log, {
      waitingNotifyCooldownMs: 60_000,
    });
    expect(tick.waitingDeliveries).toBe(1);
    expect(tick.notifiedWaiting).toBe(1);

    // hostLimited receives the rate-limited trigger_waiting_capability notification!
    const waitMsg = await connLimited.next();
    expect(waitMsg.type).toBe("trigger_waiting_capability");
    if (waitMsg.type !== "trigger_waiting_capability") {
      throw new Error("expected trigger_waiting_capability");
    }
    expect(waitMsg.triggerId).toBe("trg_needs_vault");
    expect(waitMsg.scopeId).toBe(scopeId);
    expect(waitMsg.requiredCapabilities).toEqual(["vault", "browser"]);

    // Delivery is in waiting_capability with waiting_notified_at populated.
    const row = await database.db
      .selectFrom("trigger_deliveries")
      .select(["status", "waiting_notified_at"])
      .where("trigger_id", "=", "trg_needs_vault")
      .executeTakeFirst();
    expect(row?.status).toBe("waiting_capability");
    expect(row?.waiting_notified_at).not.toBeNull();

    // A second notification sweep inside the cooldown window MUST NOT re-notify.
    const secondNotify = await notifyWaitingCapabilities(
      database.db,
      hookHosts,
      log,
      { now: new Date(), waitingNotifyCooldownMs: 60_000 },
    );
    expect(secondNotify).toBe(0);

    // Once hostCapable connects with ["vault", "browser"], delivery is immediately leased to it!
    const connCapable = await connectHost(hostCapable, {
      scopeIds: [scopeId],
      capabilities: ["vault", "browser"],
    });
    const delivered = await connCapable.next();
    expect(delivered.type).toBe("trigger_delivery");
    if (delivered.type !== "trigger_delivery") {
      throw new Error("expected trigger_delivery");
    }
    expect(delivered.delivery.triggerId).toBe("trg_needs_vault");
    expect(delivered.delivery.fencingEpoch).toBe(1);
  });
});
