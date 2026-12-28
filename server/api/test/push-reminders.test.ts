import { generateKeyPairSync, verify, type KeyObject } from "node:crypto";
import {
  createServer,
  type Http2Server,
  type IncomingHttpHeaders,
} from "node:http2";
import type { AddressInfo } from "node:net";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "vitest";

import type { AppleKey } from "../src/apple-key.ts";
import type { Database } from "../src/db.ts";
import { pushTokenMessage } from "../src/devices/signature.ts";
import { RateLimiter } from "../src/limits.ts";
import { ApnsProvider } from "../src/push/apns.ts";
import { FcmProvider } from "../src/push/fcm.ts";
import { Pusher } from "../src/push/send.ts";
import {
  defaultReminderDedupKey,
  dispatchDuePushReminders,
  MAX_PENDING_REMINDERS_PER_USER,
  purgePushReminders,
  REMINDER_GRACE_MS,
  REMINDER_TERMINAL_RETENTION_MS,
  reminderCollapseId,
} from "../src/triggers/reminders.ts";
import {
  caller,
  challenge,
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  signText,
  type TestDevice,
} from "./accounts.ts";
import { fakeFcm, fcmError, type FakeFcm } from "./fcm.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ALICE = "user_alice";
const BOB = "user_bob";
const TOPIC = "com.nodelike.sikemux.mobile";

const { publicKey: apnsPub, privateKey: apnsPriv } = generateKeyPairSync("ec", {
  namedCurve: "prime256v1",
});
const apnsKey: AppleKey = {
  keyId: "ABC123DEFG",
  teamId: "D577WD6Z5U",
  privateKey: apnsPriv,
};

interface FakeApnsSent {
  headers: IncomingHttpHeaders;
  body: Record<string, unknown>;
}

interface FakeApns {
  endpoint: string;
  sent: FakeApnsSent[];
  replies: { status: number; reason?: string }[];
  stop(): Promise<void>;
}

async function startFakeApns(publicKey: KeyObject): Promise<FakeApns> {
  const server: Http2Server = createServer();
  const fake: FakeApns = {
    endpoint: "",
    sent: [],
    replies: [],
    stop: () => new Promise((resolve) => server.close(() => resolve())),
  };
  server.on("stream", (stream, headers) => {
    const chunks: Buffer[] = [];
    stream.on("data", (chunk: Buffer) => chunks.push(chunk));
    stream.on("end", () => {
      const reply = (status: number, payload?: object) => {
        stream.respond({ ":status": status });
        stream.end(payload ? JSON.stringify(payload) : undefined);
      };
      const token = /^bearer (\S+)$/.exec(
        String(headers.authorization ?? ""),
      )?.[1];
      const [header, claims, signature] = (token ?? "").split(".");
      if (
        !header ||
        !claims ||
        !signature ||
        !verify(
          "sha256",
          Buffer.from(`${header}.${claims}`),
          { key: publicKey, dsaEncoding: "ieee-p1363" },
          Buffer.from(signature, "base64url"),
        )
      ) {
        return reply(403, { reason: "InvalidProviderToken" });
      }
      fake.sent.push({
        headers,
        body: JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<
          string,
          unknown
        >,
      });
      const next = fake.replies.shift();
      if (next) {
        return reply(
          next.status,
          next.reason ? { reason: next.reason } : undefined,
        );
      }
      reply(200);
    });
  });
  await new Promise<void>((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve()),
  );
  fake.endpoint = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  return fake;
}

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let fcm: FakeFcm;
let apns: FakeApns;
let apnsProvider: ApnsProvider;
let pusher: Pusher;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  app = testApp(database, new RateLimiter());
  fcm = await fakeFcm();
  apns = await startFakeApns(apnsPub);
  apnsProvider = new ApnsProvider(apnsKey, {
    topic: TOPIC,
    endpoints: { production: apns.endpoint, sandbox: apns.endpoint },
  });
  pusher = new Pusher({
    db: database.db,
    log,
    limiter: new RateLimiter(),
    providers: {
      apns: apnsProvider,
      fcm: new FcmProvider(fcm.account, { endpoint: fcm.endpoint }),
    },
    limits: { retryDelaysMs: [0, 0, 0] },
  });
});

afterEach(async () => {
  await pusher.stop();
  apnsProvider.close();
  await apns.stop();
  await fcm.stop();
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

async function registerPhonePush(
  userId: string,
  platform: "apns" | "fcm",
  token: string,
  sessionId: string,
) {
  const phone = await registered(app, userId, "client", { sessionId });
  const session = await sessionToken(userId, { claims: { sid: sessionId } });
  const nonce = await challenge(app, session);
  const res = await caller(app)(`/v1/devices/${phone.key}/push`, session, {
    method: "PUT",
    json: {
      platform,
      token,
      app: "production",
      ...(platform === "apns" ? { apnsEnvironment: "production" } : {}),
      nonce,
      signature: signText(phone, pushTokenMessage(nonce, phone.key, token)),
    },
  });
  expect(res.status).toBe(200);
  return phone;
}

describe("Server-side Push Reminders (Wave 2E-Push)", () => {
  it("enforces user/host scoping, validates inputs, reschedules cleanly, and enforces the active cap", async () => {
    const hostAliceA = await registered(app, ALICE, "host");
    const hostAliceB = await registered(app, ALICE, "host");
    const hostBob = await registered(app, BOB, "host");
    const fireAt = new Date(Date.now() + 5 * 60_000).toISOString();

    // Host A creates reminder -> 201
    const created = await hostRequest(
      hostAliceA,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "local:42",
        title: "Standup check-in",
        body: "Share blockers before standup",
        fireAt,
        timezone: "UTC",
      },
    );
    expect(created.status).toBe(201);
    const first = await body(created, "PushReminder");
    expect(first.hostId).toBe(hostAliceA.key);
    expect(first.status).toBe("pending");

    // Idempotent repeat -> 200 with same id
    const repeat = await hostRequest(
      hostAliceA,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "local:42",
        title: "Standup check-in (edited)",
        body: "Share blockers before standup",
        fireAt,
        timezone: "UTC",
      },
    );
    expect(repeat.status).toBe(200);
    const updated = await body(repeat, "PushReminder");
    expect(updated.id).toBe(first.id);
    expect(updated.title).toBe("Standup check-in (edited)");

    // Rescheduling cancels prior pending slot for the same triggerId
    const later = new Date(Date.now() + 10 * 60_000).toISOString();
    const rescheduled = await hostRequest(
      hostAliceA,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "local:42",
        title: "Standup check-in (rescheduled)",
        body: "Moved by 5m",
        fireAt: later,
        timezone: "UTC",
      },
    );
    expect(rescheduled.status).toBe(201);
    const rows = await database.db
      .selectFrom("push_reminders")
      .select(["id", "status"])
      .where("user_id", "=", ALICE)
      .where("trigger_id", "=", "local:42")
      .orderBy("created_at", "asc")
      .execute();
    expect(rows.map((r) => r.status)).toEqual(["cancelled", "pending"]);

    // Cross-host and cross-user isolation
    const forgeOtherHost = await hostRequest(
      hostAliceA,
      "PUT",
      "/v1/triggers/reminders",
      {
        hostId: hostAliceB.key,
        triggerId: "local:99",
        title: "Forged",
        body: "Should fail",
        fireAt,
      },
    );
    expect(forgeOtherHost.status).toBe(403);

    const bobForgeAlice = await hostRequest(
      hostBob,
      "POST",
      "/v1/triggers/reminders/local:42/cancel",
      { hostId: hostAliceA.key },
    );
    expect(bobForgeAlice.status).toBe(403);

    const bobSession = await sessionToken(BOB);
    const bobSessionOnAliceHost = await caller(app)(
      "/v1/triggers/reminders/local:42/ack",
      bobSession,
      { method: "POST", json: { hostId: hostAliceA.key } },
    );
    expect(bobSessionOnAliceHost.status).toBe(403);

    // Validation: bad timezone, bad cron, blank text
    expect(
      (
        await hostRequest(hostAliceA, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:bad1",
          title: "Bad TZ",
          body: "Body",
          fireAt,
          timezone: "Mars/Olympus",
        })
      ).status,
    ).toBe(400);
    expect(
      (
        await hostRequest(hostAliceA, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:bad2",
          title: "Bad Cron",
          body: "Body",
          fireAt,
          cronExpr: "@every:10s",
        })
      ).status,
    ).toBe(400);
    expect(
      (
        await hostRequest(hostAliceA, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:bad3",
          title: "   ",
          body: "Body",
          fireAt,
        })
      ).status,
    ).toBe(400);

    // Per-user active pending cap (fill remaining slots to MAX_PENDING_REMINDERS_PER_USER)
    const remaining = MAX_PENDING_REMINDERS_PER_USER - 1;
    await database.db
      .insertInto("push_reminders")
      .values(
        Array.from({ length: remaining }, (_, i) => ({
          user_id: ALICE,
          host_id: hostAliceA.key,
          trigger_id: `cap:${i}`,
          title: `Cap ${i}`,
          body: "Cap body",
          fire_at: new Date(fireAt),
          cron_expr: null,
          timezone: "UTC",
          status: "pending" as const,
          dedup_key: `cap:${ALICE}:${i}`,
        })),
      )
      .execute();

    const overCap = await hostRequest(
      hostAliceA,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "cap:overflow",
        title: "Too many",
        body: "Over limit",
        fireAt,
      },
    );
    expect(overCap.status).toBe(409);
  });

  it("respects the 20s grace window, delivers offline fallback to APNs and FCM, prunes dead tokens, and never regresses fired status", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const apnsToken = "aa".repeat(32);
    await registerPhonePush(ALICE, "apns", apnsToken, "sess_ios");
    await registerPhonePush(ALICE, "fcm", "fcm-token-alice", "sess_android");

    const fireMs = Date.now() + 60_000;
    const fireAt = new Date(fireMs).toISOString();
    const res = await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
      triggerId: "local:offline-1",
      title: "Deploy window",
      body: "Verify canary metrics before promoting",
      fireAt,
      timezone: "UTC",
    });
    expect(res.status).toBe(201);
    const created = await body(res, "PushReminder");

    // Within 20s grace window (T + 10s) -> must NOT fire yet
    const early = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fireMs + REMINDER_GRACE_MS - 10_000),
    });
    expect(early).toEqual({
      claimed: 0,
      pushed: 0,
      devicesSent: 0,
      devicesFailed: 0,
      rearmed: 0,
    });
    expect(apns.sent).toHaveLength(0);
    expect(fcm.sent).toHaveLength(0);

    // At T + 20s (host remained asleep / unacked) -> fires to both iOS and Android
    const due = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fireMs + REMINDER_GRACE_MS),
    });
    expect(due).toEqual({
      claimed: 1,
      pushed: 1,
      devicesSent: 2,
      devicesFailed: 0,
      rearmed: 0,
    });

    const expectedCollapse = reminderCollapseId(created.dedupKey);
    expect(expectedCollapse).toHaveLength(32);

    // APNs received a direct user-visible alert compatible with store iOS builds (no sealed blob)
    expect(apns.sent).toHaveLength(1);
    expect(apns.sent[0]?.headers["apns-push-type"]).toBe("alert");
    expect(apns.sent[0]?.headers["apns-collapse-id"]).toBe(expectedCollapse);
    expect(apns.sent[0]?.body).toEqual({
      aps: {
        alert: {
          title: "Deploy window",
          body: "Verify canary metrics before promoting",
        },
        sound: "default",
      },
      c: expectedCollapse,
      t: "alert",
    });

    // FCM received a direct notification targeting Android's existing needs-you channel
    expect(fcm.sent).toHaveLength(1);
    expect(fcm.sent[0]?.body).toMatchObject({
      token: "fcm-token-alice",
      notification: {
        title: "Deploy window",
        body: "Verify canary metrics before promoting",
      },
      data: {
        c: expectedCollapse,
        t: "alert",
      },
      android: {
        priority: "high",
        collapse_key: expectedCollapse,
        notification: {
          channel_id: "needs-you",
          tag: expectedCollapse,
        },
      },
    });

    // Late upsert with the same dedupKey must never revert terminal `fired` back to `pending`
    const lateUpsert = await hostRequest(
      hostAlice,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "local:offline-1",
        title: "Deploy window",
        body: "Verify canary metrics before promoting",
        fireAt,
        dedupKey: created.dedupKey,
        timezone: "UTC",
      },
    );
    expect(lateUpsert.status).toBe(200);
    expect((await body(lateUpsert, "PushReminder")).status).toBe("fired");

    // Dead FCM token is removed on permanent UNREGISTERED reply
    fcm.replies.push(fcmError(404, "UNREGISTERED"));
    const fire2Ms = fireMs + 120_000;
    await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
      triggerId: "local:offline-2",
      title: "Second reminder",
      body: "Check dead token cleanup",
      fireAt: new Date(fire2Ms).toISOString(),
    });
    const due2 = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fire2Ms + REMINDER_GRACE_MS),
    });
    expect(due2.claimed).toBe(1);
    expect(due2.devicesSent).toBe(1); // APNs succeeded
    expect(due2.devicesFailed).toBe(0); // FCM UNREGISTERED is pruned as noToken, not a delivery error
    const remainingTokens = await database.db
      .selectFrom("push_tokens")
      .select("token")
      .execute();
    expect(remainingTokens.map((t) => t.token)).toEqual([apnsToken]);
  });

  it("atomically claims due reminders once across concurrent dispatcher instances (zero double-fire)", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-race-token", "sess_race");

    const baseMs = Date.now() + 60_000;
    const count = 6;
    for (let i = 0; i < count; i++) {
      const res = await hostRequest(
        hostAlice,
        "PUT",
        "/v1/triggers/reminders",
        {
          triggerId: `race:${i}`,
          title: `Race reminder ${i}`,
          body: `Body ${i}`,
          fireAt: new Date(baseMs + i * 1000).toISOString(),
        },
      );
      expect(res.status).toBe(201);
    }

    const tickNow = new Date(baseMs + count * 1000 + REMINDER_GRACE_MS + 5_000);
    const results = await Promise.all([
      dispatchDuePushReminders(database.db, pusher, log, { now: tickNow }),
      dispatchDuePushReminders(database.db, pusher, log, { now: tickNow }),
      dispatchDuePushReminders(database.db, pusher, log, { now: tickNow }),
      dispatchDuePushReminders(database.db, pusher, log, { now: tickNow }),
    ]);

    const totalClaimed = results.reduce((sum, r) => sum + r.claimed, 0);
    const totalPushed = results.reduce((sum, r) => sum + r.pushed, 0);
    expect(totalClaimed).toBe(count);
    expect(totalPushed).toBe(count);
    expect(fcm.sent).toHaveLength(count);

    const collapseKeys = new Set(
      fcm.sent.map(
        (entry) =>
          (entry.body.android as { collapse_key?: string } | undefined)
            ?.collapse_key,
      ),
    );
    expect(collapseKeys.size).toBe(count);

    // Subsequent tick finds nothing left to fire
    const after = await dispatchDuePushReminders(database.db, pusher, log, {
      now: tickNow,
    });
    expect(after.claimed).toBe(0);
    expect(fcm.sent).toHaveLength(count);
  });

  it("suppresses cloud push when an awake host acks, and re-arms recurring reminders on both ack and offline fire", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-ack-token", "sess_ack");

    // 1. One-shot ack suppresses cloud push completely
    const oneShotMs = Date.now() + 60_000;
    const dedup = defaultReminderDedupKey(
      hostAlice.key,
      "local:awake-1",
      oneShotMs,
    );
    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:awake-1",
          title: "Awake host timer",
          body: "Should fire locally only",
          fireAt: new Date(oneShotMs).toISOString(),
          dedupKey: dedup,
        })
      ).status,
    ).toBe(201);

    const ackRes = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:awake-1/ack",
      { dedupKey: dedup },
    );
    expect(ackRes.status).toBe(200);
    const ackPayload = await body(ackRes, "PushReminderAckResult");
    expect(ackPayload.acked).toBe(true);
    expect(ackPayload.reminder?.status).toBe("acked_by_host");

    // Dispatcher past grace window sees zero due reminders -> zero double-notify
    const afterAck = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(oneShotMs + REMINDER_GRACE_MS + 10_000),
    });
    expect(afterAck.claimed).toBe(0);
    expect(fcm.sent).toHaveLength(0);

    // 2. Recurring reminder acked by host arms next occurrence
    const recMs = Date.now() + 120_000;
    const recDedup = defaultReminderDedupKey(
      hostAlice.key,
      "local:rec-1",
      recMs,
    );
    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:rec-1",
          title: "Hourly review",
          body: "Check open items",
          fireAt: new Date(recMs).toISOString(),
          cronExpr: "@every:3600s",
          timezone: "UTC",
          dedupKey: recDedup,
        })
      ).status,
    ).toBe(201);

    const recAckRes = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:rec-1/ack",
      { dedupKey: recDedup },
    );
    expect(recAckRes.status).toBe(200);
    const recAck = await body(recAckRes, "PushReminderAckResult");
    expect(recAck.acked).toBe(true);
    expect(recAck.nextReminder?.status).toBe("pending");
    const nextSlotMs = Date.parse(recAck.nextReminder?.fireAt ?? "");
    expect(nextSlotMs).toBe(recMs + 3600_000);

    // 3. When host later sleeps past the re-armed slot, dispatcher fires AND re-arms the following slot
    const offlineRec = await dispatchDuePushReminders(
      database.db,
      pusher,
      log,
      {
        now: new Date(nextSlotMs + REMINDER_GRACE_MS),
      },
    );
    expect(offlineRec.claimed).toBe(1);
    expect(offlineRec.pushed).toBe(1);
    expect(offlineRec.rearmed).toBe(1);
    expect(fcm.sent).toHaveLength(1);

    const slots = await database.db
      .selectFrom("push_reminders")
      .select(["status", "fire_at"])
      .where("user_id", "=", ALICE)
      .where("trigger_id", "=", "local:rec-1")
      .orderBy("fire_at", "asc")
      .execute();
    expect(slots.map((s) => s.status)).toEqual([
      "acked_by_host",
      "fired",
      "pending",
    ]);
  });

  it("cleans up cancelled reminders via cancel and DELETE and purges old terminal rows", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-cancel-token", "sess_cancel");

    const fireMs = Date.now() + 60_000;
    for (const id of ["local:cancel-post", "local:cancel-del"]) {
      expect(
        (
          await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
            triggerId: id,
            title: `Cancel me ${id}`,
            body: "Should never push",
            fireAt: new Date(fireMs).toISOString(),
          })
        ).status,
      ).toBe(201);
    }

    const cancelPost = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:cancel-post/cancel",
    );
    expect(cancelPost.status).toBe(200);
    expect(await body(cancelPost, "PushReminderCancelResult")).toEqual({
      cancelled: 1,
    });

    const cancelDel = await hostRequest(
      hostAlice,
      "DELETE",
      "/v1/triggers/reminders/local:cancel-del",
    );
    expect(cancelDel.status).toBe(204);

    // Neither cancelled reminder fires
    const tick = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fireMs + REMINDER_GRACE_MS + 10_000),
    });
    expect(tick.claimed).toBe(0);
    expect(fcm.sent).toHaveLength(0);

    // Add one live pending reminder to confirm purge only removes old terminal rows
    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:keep-pending",
          title: "Still pending",
          body: "Keep me",
          fireAt: new Date(fireMs + 3600_000).toISOString(),
        })
      ).status,
    ).toBe(201);

    const purged = await purgePushReminders(
      database.db,
      log,
      new Date(Date.now() + REMINDER_TERMINAL_RETENTION_MS + 60_000),
    );
    expect(purged).toBe(2);

    const left = await database.db
      .selectFrom("push_reminders")
      .select(["trigger_id", "status"])
      .execute();
    expect(left).toEqual([
      { trigger_id: "local:keep-pending", status: "pending" },
    ]);
  });
});
