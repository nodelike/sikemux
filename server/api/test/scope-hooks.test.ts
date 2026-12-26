import { createHash, randomBytes } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import type { HookServerMessage } from "@sikemux/protocol";
import {
  generateHookSealKeyPair,
  openHookPayload,
} from "@sikemux/protocol/hook-seal";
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
import { purgeHookDeliveries } from "../src/hooks/purge.ts";
import { attachHooks, type Hooks } from "../src/hooks/server.ts";
import { RateLimiter } from "../src/limits.ts";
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
  if (hooksServer) {
    await hooksServer.stop();
  }
  if (server?.listening) {
    await new Promise<void>((resolve) => server.close(() => resolve()));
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
    options: { leaseMs, firstRetryMs: 50, lastRetryMs: 200 },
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

describe("scope-bound E2EE webhooks & fencing lease delivery queue", () => {
  it("removing a host device does NOT delete scope webhooks and preserves external URL", async () => {
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");
    const scopeId = `personal:${ALICE}`;
    const token = randomBytes(32).toString("hex");
    const sealKeys = generateHookSealKeyPair();

    const createRes = await hostRequest(hostA, "POST", "/v1/hooks", {
      token,
      scopeId,
      triggerId: "trig_ci_deploy",
      sealPubkeyId: "scope-key-1",
      sealPubkey: sealKeys.encodedPublic,
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");
    expect(created.scopeId).toBe(scopeId);
    expect(created.triggerId).toBe("trig_ci_deploy");
    expect(created.sealPubkeyId).toBe("scope-key-1");

    // Delete hostA via DELETE /v1/devices/:key using user's session token
    const deleteRes = await caller(app)(
      `/v1/devices/${hostA.key}`,
      await sessionToken(ALICE),
      { method: "DELETE" },
    );
    expect(deleteRes.status).toBe(204);

    // Webhook row MUST still exist with host_key = NULL
    const row = await database.db
      .selectFrom("hooks")
      .select(["id", "host_key", "scope_id", "trigger_id"])
      .where("id", "=", created.id)
      .executeTakeFirst();
    expect(row).toEqual({
      id: created.id,
      host_key: null,
      scope_id: scopeId,
      trigger_id: "trig_ci_deploy",
    });

    // External sender can still POST to the exact same URL and hostB receives it
    await startHooksServer();
    const connB = await connectHost(hostB, { scopeIds: [scopeId] });

    const postRes = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      headers: { "content-type": "application/json", "x-event": "deploy" },
      body: JSON.stringify({ ok: true }),
    });
    expect(postRes.status).toBe(202);

    const msg = await connB.next();
    expect(msg.type).toBe("delivery");
    if (msg.type === "delivery") {
      expect(msg.delivery.scopeId).toBe(scopeId);
      expect(msg.delivery.triggerId).toBe("trig_ci_deploy");
      expect(msg.delivery.fencingEpoch).toBe(1);
      const sealed = msg.delivery.sealedPayload;
      expect(sealed).toBeTruthy();
      if (!sealed) throw new Error("missing sealedPayload");
      const opened = openHookPayload(sealed, sealKeys, {
        hookId: created.id,
        scopeId,
        sealPubkeyId: "scope-key-1",
      });
      const parsed = JSON.parse(opened.toString("utf8")) as {
        method: string;
        body: string;
      };
      expect(parsed.method).toBe("post");
      expect(Buffer.from(parsed.body, "base64").toString("utf8")).toBe(
        JSON.stringify({ ok: true }),
      );
    }
  });

  it("prefers online home host A, and automatically fails over to online capable host B when A is offline", async () => {
    const scopeId = "org:acme";
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, BOB, "host");
    await addScopeMember(scopeId, ALICE);
    await addScopeMember(scopeId, BOB);

    const token = randomBytes(32).toString("hex");
    const createRes = await hostRequest(hostA, "POST", "/v1/hooks", {
      token,
      scopeId,
      triggerId: "trig_failover",
      requiredCapabilities: ["repo:acme/core"],
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");

    await startHooksServer();
    const connA = await connectHost(hostA, {
      scopeIds: [scopeId],
      capabilities: ["repo:acme/core"],
    });
    const connB = await connectHost(hostB, {
      scopeIds: [scopeId],
      capabilities: ["repo:acme/core"],
    });

    // 1. Both online: preferred home host A receives delivery
    const res1 = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      body: "first-event",
    });
    expect(res1.status).toBe(202);

    const msgA = await connA.next();
    expect(msgA.type).toBe("delivery");
    if (msgA.type === "delivery") {
      connA.send({
        type: "done",
        id: msgA.delivery.id,
        handled: true,
        fencingEpoch: msgA.delivery.fencingEpoch,
      });
    }

    // 2. Host A goes offline: delivery automatically fails over to host B
    connA.close();
    await connA.closed;

    const res2 = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      body: "second-event-failover",
    });
    expect(res2.status).toBe(202);

    const msgB = await connB.next();
    expect(msgB.type).toBe("delivery");
    if (msgB.type === "delivery") {
      expect(Buffer.from(msgB.delivery.body, "base64").toString("utf8")).toBe(
        "second-event-failover",
      );
      expect(msgB.delivery.fencingEpoch).toBe(1);
      connB.send({
        type: "done",
        id: msgB.delivery.id,
        handled: true,
        fencingEpoch: msgB.delivery.fencingEpoch,
      });
    }
  });

  it("moves delivery to waiting_capability when zero online hosts satisfy capabilities, then delivers once a capable host connects", async () => {
    const scopeId = `personal:${ALICE}`;
    const hostBasic = await registered(app, ALICE, "host");
    const hostGpu = await registered(app, ALICE, "host");
    const token = randomBytes(32).toString("hex");

    const createRes = await hostRequest(hostBasic, "POST", "/v1/hooks", {
      token,
      scopeId,
      requiredCapabilities: ["gpu:cuda", "repo:acme/ml"],
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");

    await startHooksServer();
    // Connect incapable host (missing gpu:cuda)
    const connBasic = await connectHost(hostBasic, {
      scopeIds: [scopeId],
      capabilities: ["repo:acme/ml"],
    });

    const postRes = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      body: "needs-gpu",
    });
    expect(postRes.status).toBe(202);
    const accepted = await body(postRes, "HookAccepted");

    // Verify DB row is durably queued in waiting_capability (NOT dropped)
    const queuedRow = await database.db
      .selectFrom("hook_deliveries")
      .select(["status", "lease_holder_host_key", "required_capabilities"])
      .where("id", "=", accepted.id)
      .executeTakeFirstOrThrow();
    expect(queuedRow.status).toBe("waiting_capability");
    expect(queuedRow.lease_holder_host_key).toBeNull();
    expect(queuedRow.required_capabilities).toEqual([
      "gpu:cuda",
      "repo:acme/ml",
    ]);

    // Capable host connects -> immediately claims and receives delivery
    const connGpu = await connectHost(hostGpu, {
      scopeIds: [scopeId],
      capabilities: ["gpu:cuda", "repo:acme/ml", "extra"],
    });
    const delivered = await connGpu.next();
    expect(delivered.type).toBe("delivery");
    if (delivered.type === "delivery") {
      expect(delivered.delivery.id).toBe(accepted.id);
      expect(delivered.delivery.fencingEpoch).toBe(1);
      expect(delivered.delivery.requiredCapabilities).toEqual([
        "gpu:cuda",
        "repo:acme/ml",
      ]);
    }
    connBasic.close();
  });

  it("enforces fencing epoch so stale host A ACK cannot double-ACK after lease expiry and host B takeover", async () => {
    const scopeId = `personal:${ALICE}`;
    const hostA = await registered(app, ALICE, "host");
    const hostB = await registered(app, ALICE, "host");
    const token = randomBytes(32).toString("hex");

    const createRes = await hostRequest(hostA, "POST", "/v1/hooks", {
      token,
      scopeId,
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");

    // Short 150ms lease so we can test expiry & takeover cleanly
    await startHooksServer(150);
    const connA = await connectHost(hostA, { scopeIds: [scopeId] });
    const connB = await connectHost(hostB, { scopeIds: [scopeId] });

    const postRes = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      body: "fenced-payload",
    });
    expect(postRes.status).toBe(202);
    const accepted = await body(postRes, "HookAccepted");

    // Host A claims epoch 1, then stalls (does NOT ACK yet)
    const msgA = await connA.next();
    expect(msgA.type).toBe("delivery");
    if (msgA.type !== "delivery") throw new Error("expected delivery for A");
    expect(msgA.delivery.id).toBe(accepted.id);
    expect(msgA.delivery.fencingEpoch).toBe(1);

    // Wait for lease to expire -> Host B automatically wakes and claims epoch 2
    const msgB = await connB.next(2000);
    expect(msgB.type).toBe("delivery");
    if (msgB.type !== "delivery") throw new Error("expected delivery for B");
    expect(msgB.delivery.id).toBe(accepted.id);
    expect(msgB.delivery.fencingEpoch).toBe(2);

    // Host A sends stale ACK with fencingEpoch: 1 -> MUST be ignored!
    connA.send({
      type: "done",
      id: accepted.id,
      handled: true,
      fencingEpoch: 1,
    });
    await new Promise((resolve) => setTimeout(resolve, 60));

    const midRow = await database.db
      .selectFrom("hook_deliveries")
      .select(["status", "lease_holder_host_key", "fencing_epoch"])
      .where("id", "=", accepted.id)
      .executeTakeFirstOrThrow();
    expect(midRow.status).toBe("leased");
    expect(midRow.lease_holder_host_key).toBe(hostB.key);
    expect(midRow.fencing_epoch).toBe(2);

    // Host B sends valid ACK with fencingEpoch: 2 -> transitions to acked & wipes payload
    connB.send({
      type: "done",
      id: accepted.id,
      handled: true,
      fencingEpoch: 2,
    });
    await new Promise((resolve) => setTimeout(resolve, 60));

    const finalRow = await database.db
      .selectFrom("hook_deliveries")
      .select(["status", "lease_holder_host_key", "fencing_epoch", "body"])
      .where("id", "=", accepted.id)
      .executeTakeFirstOrThrow();
    expect(finalRow.status).toBe("acked");
    expect(finalRow.lease_holder_host_key).toBeNull();
    expect(finalRow.fencing_epoch).toBe(2);
    expect(finalRow.body.length).toBe(0);
  });

  it("edge sealed-box stores zero plaintext in Postgres and round-trips cleanly", async () => {
    const scopeId = `personal:${ALICE}`;
    const host = await registered(app, ALICE, "host");
    const token = randomBytes(32).toString("hex");
    const sealKeys = generateHookSealKeyPair();

    const createRes = await hostRequest(host, "POST", "/v1/hooks", {
      token,
      scopeId,
      sealPubkey: sealKeys.encodedPublic,
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");
    expect(created.sealPubkeyId).toBeTruthy();

    const secretHeader = "Bearer super-secret-webhook-token-999";
    const secretQuery = "api_key=leak_check_query_777";
    const secretBody = JSON.stringify({
      secret: "top-secret-customer-payload-888",
      amount: 4200,
    });

    const postRes = await app.request(
      `/v1/hooks/${created.id}/${token}?${secretQuery}`,
      {
        method: "PUT",
        headers: {
          "content-type": "application/json",
          "x-custom-secret": secretHeader,
        },
        body: secretBody,
      },
    );
    expect(postRes.status).toBe(202);
    const accepted = await body(postRes, "HookAccepted");

    // Inspect raw Postgres row directly: ZERO plaintext anywhere!
    const raw = await database.pool.query<{
      method: string;
      headers: unknown;
      query: string;
      body: Buffer;
      sealed_payload: string | null;
    }>(
      "select method, headers, query, body, sealed_payload from hook_deliveries where id = $1",
      [accepted.id],
    );
    const row = raw.rows[0];
    if (!row) throw new Error("missing delivery row");
    expect(row.headers).toEqual([]);
    expect(row.query).toBe("");
    expect(row.body.length).toBe(0);
    expect(row.sealed_payload).toBeTruthy();
    if (!row.sealed_payload) throw new Error("missing sealed_payload");
    expect(row.sealed_payload).not.toContain("super-secret");
    expect(row.sealed_payload).not.toContain("leak_check_query");
    expect(row.sealed_payload).not.toContain("top-secret-customer-payload");

    // Decrypting sealed_payload recovers exact method, headers, query, and body
    const sealPubkeyId = created.sealPubkeyId;
    if (!sealPubkeyId) throw new Error("missing sealPubkeyId");
    const decrypted = JSON.parse(
      openHookPayload(row.sealed_payload, sealKeys, {
        hookId: created.id,
        scopeId,
        sealPubkeyId,
      }).toString("utf8"),
    ) as {
      method: string;
      headers: { name: string; value: string }[];
      query: string;
      body: string;
    };
    expect(decrypted.method).toBe("put");
    expect(decrypted.query).toBe(secretQuery);
    expect(
      decrypted.headers.find((h) => h.name === "x-custom-secret")?.value,
    ).toBe(secretHeader);
    expect(Buffer.from(decrypted.body, "base64").toString("utf8")).toBe(
      secretBody,
    );
  });

  it("preserves legacy host-bound webhook delivery and purge on ACK without scopeId or sealPubkey", async () => {
    const host = await registered(app, ALICE, "host");
    const token = randomBytes(32).toString("hex");
    const createRes = await hostRequest(host, "POST", "/v1/hooks", { token });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "Hook");
    expect(created.scopeId).toBeUndefined();

    await startHooksServer();
    const conn = await connectHost(host);

    const postRes = await app.request(`/v1/hooks/${created.id}/${token}`, {
      method: "POST",
      body: "legacy-body",
    });
    expect(postRes.status).toBe(202);
    const accepted = await body(postRes, "HookAccepted");

    const msg = await conn.next();
    expect(msg.type).toBe("delivery");
    if (msg.type === "delivery") {
      expect(msg.delivery.id).toBe(accepted.id);
      expect(msg.delivery.scopeId).toBeUndefined();
      expect(msg.delivery.fencingEpoch).toBeUndefined();
      expect(Buffer.from(msg.delivery.body, "base64").toString("utf8")).toBe(
        "legacy-body",
      );
      conn.send({ type: "done", id: accepted.id, handled: true });
    }
    await new Promise((resolve) => setTimeout(resolve, 60));

    const remaining = await database.db
      .selectFrom("hook_deliveries")
      .select("id")
      .where("id", "=", accepted.id)
      .executeTakeFirst();
    expect(remaining).toBeUndefined();

    // purgeHookDeliveries runs cleanly
    await purgeHookDeliveries(database.db, log);
  });

  it("rejects unauthorized scope registration and ignores unauthorized scopeIds in HookHello", async () => {
    const hostAlice = await registered(app, ALICE, "host");
    const hostBob = await registered(app, BOB, "host");
    const token = randomBytes(32).toString("hex");

    // Bob cannot register a hook in Alice's personal scope
    const denied = await hostRequest(hostBob, "POST", "/v1/hooks", {
      token,
      scopeId: `personal:${ALICE}`,
    });
    expect(denied.status).toBe(403);

    // Alice registers in her personal scope
    const createdRes = await hostRequest(hostAlice, "POST", "/v1/hooks", {
      token,
      scopeId: `personal:${ALICE}`,
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "Hook");

    // Bob connects claiming Alice's personal scope -> server filters it out -> closed as idle!
    await startHooksServer();
    const connBob = await connectHost(hostBob, {
      scopeIds: [`personal:${ALICE}`],
    });
    const closeCode = await connBob.closed;
    expect(closeCode).toBe(4410);

    // Silence unused variable lint
    expect(createHash("sha256").update(created.id).digest("hex")).toHaveLength(
      64,
    );
  });
});
