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
  computeNextReminderFireAt,
  defaultReminderDedupKey,
  dispatchDuePushReminders,
  MAX_PENDING_REMINDERS_PER_USER,
  purgePushReminders,
  REMINDER_GRACE_MS,
  REMINDER_TERMINAL_RETENTION_MS,
  reminderCollapseId,
  scrubReminderText,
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

  it("scrubs emails and secret patterns before persisting and before forwarding to APNs/FCM", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-scrub-token", "sess_scrub");

    const fireMs = Date.now() + 60_000;
    const dirtyTitle =
      'Notify alice@example.com with whsec_abcdef1234567890 password="hunter2"';
    const dirtyBody =
      '{"secret": "my-prod-secret"} DB_PASSWORD=pg_secret_pw AWS_SECRET_ACCESS_KEY=aws_key_999 STRIPE_WEBHOOK_SECRET=whsec_9876543210 sk_test_51abc123456 rk_test_51abc123456 pk_test_51abc123456 vault:org/prod/api_key';

    const putRes = await hostRequest(
      hostAlice,
      "PUT",
      "/v1/triggers/reminders",
      {
        triggerId: "local:scrub-1",
        title: dirtyTitle,
        body: dirtyBody,
        fireAt: new Date(fireMs).toISOString(),
      },
    );
    expect(putRes.status).toBe(201);
    const saved = await body(putRes, "PushReminder");

    for (const leaked of [
      "alice@example.com",
      "whsec_abcdef1234567890",
      "hunter2",
      "my-prod-secret",
      "pg_secret_pw",
      "aws_key_999",
      "whsec_9876543210",
      "sk_test_51abc123456",
      "rk_test_51abc123456",
      "pk_test_51abc123456",
      "vault:org/prod/api_key",
    ]) {
      expect(saved.title).not.toContain(leaked);
      expect(saved.body).not.toContain(leaked);
    }

    // Even if an unscrubbed row exists directly in Postgres, dispatcher scrubs before APNs/FCM.
    await database.db
      .insertInto("push_reminders")
      .values({
        user_id: ALICE,
        host_id: hostAlice.key,
        trigger_id: "local:scrub-direct",
        title: "Direct bob@corp.com api_key: 'super_secret'",
        body: "Use vault:vlt_1234567890abcdef and sk_test_direct123456",
        fire_at: new Date(fireMs),
        cron_expr: null,
        timezone: "UTC",
        status: "pending",
        dedup_key: `direct:${hostAlice.key}:scrub`,
      })
      .execute();

    const tick = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fireMs + REMINDER_GRACE_MS),
    });
    expect(tick.pushed).toBe(2);
    const directPush = fcm.sent.find((entry) =>
      String(
        (entry.body.notification as { title?: string } | undefined)?.title ??
          "",
      ).startsWith("Direct "),
    );
    expect(directPush).toBeDefined();
    const notif = directPush?.body.notification as {
      title: string;
      body: string;
    };
    expect(notif.title).not.toContain("bob@corp.com");
    expect(notif.title).not.toContain("super_secret");
    expect(notif.body).not.toContain("vault:vlt_1234567890abcdef");
    expect(notif.body).not.toContain("sk_test_direct123456");

    // Non-secret text stays intact
    expect(
      scrubReminderText("max_tokens: 4096, token_count = 5", 160, "Reminder"),
    ).toBe("max_tokens: 4096, token_count = 5");
  });

  it("enforces an hourly minimum recurrence floor for @every and 5-field cron expressions", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const fireAt = new Date(Date.now() + 60_000).toISOString();

    for (const badCron of [
      "@every:60s",
      "@every:3599s",
      "* * * * *",
      "*/5 * * * *",
      "0,30 * * * *",
      "0,15,30,45 9 * * 1-5",
    ]) {
      const res = await hostRequest(
        hostAlice,
        "PUT",
        "/v1/triggers/reminders",
        {
          triggerId: `local:bad-${badCron.replace(/[^a-z0-9]/gi, "_")}`,
          title: "Too frequent",
          body: "Should be rejected",
          fireAt,
          cronExpr: badCron,
          timezone: "UTC",
        },
      );
      expect(res.status, `expected 400 for ${badCron}`).toBe(400);
    }

    for (const okCron of ["@every:3600s", "0 * * * *", "15 9 * * 1-5"]) {
      const res = await hostRequest(
        hostAlice,
        "PUT",
        "/v1/triggers/reminders",
        {
          triggerId: `local:ok-${okCron.replace(/[^a-z0-9]/gi, "_")}`,
          title: "Hourly or slower",
          body: "Allowed",
          fireAt,
          cronExpr: okCron,
          timezone: "UTC",
        },
      );
      expect(res.status, `expected 201 for ${okCron}`).toBe(201);
    }
  });

  it("anchors @every:<seconds>s re-arming with zero drift across delayed fires and late acks", async () => {
    const anchorMs = Date.UTC(2027, 0, 1, 10, 0, 0);
    // Delayed by 20s grace -> still lands on exact 11:00:00 (zero drift)
    expect(
      computeNextReminderFireAt(
        "@every:3600s",
        "UTC",
        anchorMs + 20_000,
        anchorMs,
      ),
    ).toBe(anchorMs + 3_600_000);
    // Delayed by 2.5h outage -> skips ahead cleanly to 13:00:00 (exact multiple of 3600s)
    expect(
      computeNextReminderFireAt(
        "@every:3600s",
        "UTC",
        anchorMs + 2.5 * 3_600_000,
        anchorMs,
      ),
    ).toBe(anchorMs + 3 * 3_600_000);

    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-drift-token", "sess_drift");

    // Round-trip via dispatcher (20s past fire_at) AND late host ack (15s past fire_at)
    const slot0Ms = Date.now() + 60_000;
    const slot1Ms = slot0Ms + 3_600_000;
    const slot2Ms = slot0Ms + 2 * 3_600_000;
    const dedup0 = defaultReminderDedupKey(
      hostAlice.key,
      "local:anchor-1",
      slot0Ms,
    );

    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:anchor-1",
          title: "Hourly anchor",
          body: "No drift",
          fireAt: new Date(slot0Ms).toISOString(),
          cronExpr: "@every:3600s",
          timezone: "UTC",
          dedupKey: dedup0,
        })
      ).status,
    ).toBe(201);

    // Offline fire at T + 25s -> re-armed slot MUST be exact slot1Ms (not slot0Ms + 25s + 1h)
    const firedOffline = await dispatchDuePushReminders(
      database.db,
      pusher,
      log,
      {
        now: new Date(slot0Ms + REMINDER_GRACE_MS + 5_000),
      },
    );
    expect(firedOffline.rearmed).toBe(1);

    const pending1 = await database.db
      .selectFrom("push_reminders")
      .select(["fire_at", "dedup_key"])
      .where("user_id", "=", ALICE)
      .where("trigger_id", "=", "local:anchor-1")
      .where("status", "=", "pending")
      .executeTakeFirstOrThrow();
    expect(new Date(pending1.fire_at).getTime()).toBe(slot1Ms);
    expect(pending1.dedup_key).toBe(
      defaultReminderDedupKey(hostAlice.key, "local:anchor-1", slot1Ms),
    );

    // Late host ack on slot1 (without explicit nextFireAt) -> exact slot2Ms
    const ackRes = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:anchor-1/ack",
      { dedupKey: pending1.dedup_key },
    );
    expect(ackRes.status).toBe(200);
    const acked = await body(ackRes, "PushReminderAckResult");
    expect(acked.acked).toBe(true);
    expect(Date.parse(acked.nextReminder?.fireAt ?? "")).toBe(slot2Ms);
    expect(acked.nextReminder?.dedupKey).toBe(
      defaultReminderDedupKey(hostAlice.key, "local:anchor-1", slot2Ms),
    );
  });

  it("re-arms cleanly on ack over a previously cancelled dedup_key without breaking idempotency for terminal slots", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const slot0Ms = Date.now() + 60_000;
    const slot1Ms = slot0Ms + 3_600_000;
    const dedup0 = defaultReminderDedupKey(
      hostAlice.key,
      "local:rearm-cancel",
      slot0Ms,
    );
    const dedup1 = defaultReminderDedupKey(
      hostAlice.key,
      "local:rearm-cancel",
      slot1Ms,
    );

    // Pre-existing cancelled row for slot1
    await database.db
      .insertInto("push_reminders")
      .values({
        user_id: ALICE,
        host_id: hostAlice.key,
        trigger_id: "local:rearm-cancel",
        title: "Old cancelled title",
        body: "Old cancelled body",
        fire_at: new Date(slot1Ms),
        cron_expr: "@every:3600s",
        timezone: "UTC",
        status: "cancelled",
        dedup_key: dedup1,
      })
      .execute();

    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:rearm-cancel",
          title: "Fresh title",
          body: "Fresh body",
          fireAt: new Date(slot0Ms).toISOString(),
          cronExpr: "@every:3600s",
          timezone: "UTC",
          dedupKey: dedup0,
        })
      ).status,
    ).toBe(201);

    const ackRes = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:rearm-cancel/ack",
      { dedupKey: dedup0 },
    );
    expect(ackRes.status).toBe(200);
    const ack = await body(ackRes, "PushReminderAckResult");
    expect(ack.acked).toBe(true);
    expect(ack.nextReminder?.dedupKey).toBe(dedup1);
    expect(ack.nextReminder?.status).toBe("pending");
    expect(ack.nextReminder?.title).toBe("Fresh title");

    // If the next slot is already fired, ack must NOT overwrite or reactivate it
    const slot2Ms = slot1Ms + 3_600_000;
    const dedup2 = defaultReminderDedupKey(
      hostAlice.key,
      "local:rearm-cancel",
      slot2Ms,
    );
    await database.db
      .insertInto("push_reminders")
      .values({
        user_id: ALICE,
        host_id: hostAlice.key,
        trigger_id: "local:rearm-cancel",
        title: "Already fired",
        body: "Terminal",
        fire_at: new Date(slot2Ms),
        cron_expr: "@every:3600s",
        timezone: "UTC",
        status: "fired",
        dedup_key: dedup2,
      })
      .execute();

    const ack2Res = await hostRequest(
      hostAlice,
      "POST",
      "/v1/triggers/reminders/local:rearm-cancel/ack",
      { dedupKey: dedup1 },
    );
    expect(ack2Res.status).toBe(200);
    const ack2 = await body(ack2Res, "PushReminderAckResult");
    expect(ack2.acked).toBe(true);
    expect(ack2.nextReminder).toBeUndefined();
    const slot2Row = await database.db
      .selectFrom("push_reminders")
      .select("status")
      .where("user_id", "=", ALICE)
      .where("dedup_key", "=", dedup2)
      .executeTakeFirstOrThrow();
    expect(slot2Row.status).toBe("fired");
  });

  it("skips frozen and deleted accounts in both dispatcher and sendUserAlert", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const hostBob = await registered(app, BOB, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-frozen-alice", "sess_fa");
    await registerPhonePush(BOB, "fcm", "fcm-deleted-bob", "sess_db");

    const fireMs = Date.now() + 60_000;
    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:frozen-1",
          title: "Frozen reminder",
          body: "Must not fire",
          fireAt: new Date(fireMs).toISOString(),
        })
      ).status,
    ).toBe(201);
    expect(
      (
        await hostRequest(hostBob, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:deleted-1",
          title: "Deleted reminder",
          body: "Must not fire",
          fireAt: new Date(fireMs).toISOString(),
        })
      ).status,
    ).toBe(201);

    await database.db
      .updateTable("users")
      .set({ frozen_at: new Date() })
      .where("id", "=", ALICE)
      .execute();
    await database.db
      .updateTable("users")
      .set({ deleted_at: new Date() })
      .where("id", "=", BOB)
      .execute();

    const tick = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(fireMs + REMINDER_GRACE_MS),
    });
    expect(tick).toEqual({
      claimed: 0,
      pushed: 0,
      devicesSent: 0,
      devicesFailed: 0,
      rearmed: 0,
    });

    const directFrozen = await pusher.sendUserAlert({
      userId: ALICE,
      collapseId: "c-frozen",
      title: "Direct frozen",
      body: "Blocked",
    });
    expect(directFrozen).toEqual({
      attempted: 0,
      sent: 0,
      failed: 0,
      noToken: 0,
    });
    const directDeleted = await pusher.sendUserAlert({
      userId: BOB,
      collapseId: "c-deleted",
      title: "Direct deleted",
      body: "Blocked",
    });
    expect(directDeleted).toEqual({
      attempted: 0,
      sent: 0,
      failed: 0,
      noToken: 0,
    });
    expect(fcm.sent).toHaveLength(0);
  });

  it("retries transient push failures up to 2 attempts, recovers expired crash leases, and bounds slow deliveries", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    await registerPhonePush(ALICE, "fcm", "fcm-retry-token", "sess_retry");

    // 1. Transient FCM outage on attempt 1 -> stays pending with backoff; attempt 2 succeeds -> fired + rearmed
    const fireMs = Date.now() + 60_000;
    expect(
      (
        await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
          triggerId: "local:retry-1",
          title: "Transient test",
          body: "Should survive temporary 503",
          fireAt: new Date(fireMs).toISOString(),
          cronExpr: "@every:3600s",
          timezone: "UTC",
        })
      ).status,
    ).toBe(201);

    // Exhaust Pusher's 4 in-call attempts (1 initial + 3 retries) with 503 so sendUserAlert returns failed: 1
    fcm.replies.push(
      fcmError(503, "UNAVAILABLE"),
      fcmError(503, "UNAVAILABLE"),
      fcmError(503, "UNAVAILABLE"),
      fcmError(503, "UNAVAILABLE"),
    );

    const t1 = new Date(fireMs + REMINDER_GRACE_MS);
    const attempt1 = await dispatchDuePushReminders(database.db, pusher, log, {
      now: t1,
      retryBackoffMs: 10_000,
    });
    expect(attempt1).toEqual({
      claimed: 1,
      pushed: 0,
      devicesSent: 0,
      devicesFailed: 1,
      rearmed: 0,
    });

    const afterAttempt1 = await database.db
      .selectFrom("push_reminders")
      .select(["status", "attempts", "lease_until"])
      .where("user_id", "=", ALICE)
      .where("trigger_id", "=", "local:retry-1")
      .executeTakeFirstOrThrow();
    expect(afterAttempt1.status).toBe("pending");
    expect(afterAttempt1.attempts).toBe(1);
    expect(afterAttempt1.lease_until).not.toBeNull();

    // During backoff (t1 + 5s) -> not reclaimed yet
    const duringBackoff = await dispatchDuePushReminders(
      database.db,
      pusher,
      log,
      {
        now: new Date(t1.getTime() + 5_000),
        retryBackoffMs: 10_000,
      },
    );
    expect(duringBackoff.claimed).toBe(0);

    // After backoff (t1 + 10s), FCM recovers -> attempt 2 delivers, marks fired, and re-arms
    const attempt2 = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(t1.getTime() + 10_000),
      retryBackoffMs: 10_000,
    });
    expect(attempt2).toEqual({
      claimed: 1,
      pushed: 1,
      devicesSent: 1,
      devicesFailed: 0,
      rearmed: 1,
    });

    // 2. Simulated pod crash on attempt 1 (expired lease) -> reclaimed and delivered
    const crashMs = fireMs + 120_000;
    await database.db
      .insertInto("push_reminders")
      .values({
        user_id: ALICE,
        host_id: hostAlice.key,
        trigger_id: "local:crash-recover",
        title: "Crash recovery",
        body: "Reclaim me",
        fire_at: new Date(crashMs),
        cron_expr: null,
        timezone: "UTC",
        status: "pending",
        dedup_key: `crash:${hostAlice.key}:1`,
        attempts: 1,
        lease_until: new Date(crashMs + REMINDER_GRACE_MS - 1_000),
      })
      .execute();

    const recovered = await dispatchDuePushReminders(database.db, pusher, log, {
      now: new Date(crashMs + REMINDER_GRACE_MS),
    });
    expect(recovered.claimed).toBe(1);
    expect(recovered.pushed).toBe(1);

    // 3. Slow hanging delivery times out at deliveryTimeoutMs without starving concurrent reminders
    const slowMs = fireMs + 180_000;
    for (const id of ["local:slow-1", "local:fast-1", "local:fast-2"]) {
      await hostRequest(hostAlice, "PUT", "/v1/triggers/reminders", {
        triggerId: id,
        title: id,
        body: "Concurrency test",
        fireAt: new Date(slowMs).toISOString(),
      });
    }

    const slowPusher = {
      sendUserAlert: async (alert: { title: string }) => {
        if (alert.title === "local:slow-1") {
          await new Promise((resolve) => setTimeout(resolve, 2_000));
        }
        return { attempted: 1, sent: 1, failed: 0, noToken: 0 };
      },
    } as unknown as Pusher;

    const startedAt = Date.now();
    const bounded = await dispatchDuePushReminders(
      database.db,
      slowPusher,
      log,
      {
        now: new Date(slowMs + REMINDER_GRACE_MS),
        concurrency: 4,
        deliveryTimeoutMs: 60,
        maxAttempts: 1,
      },
    );
    const elapsedMs = Date.now() - startedAt;
    expect(bounded.claimed).toBe(3);
    expect(bounded.pushed).toBe(2);
    expect(bounded.devicesFailed).toBe(1);
    expect(elapsedMs).toBeLessThan(500);
  });
});
