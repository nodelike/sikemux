import { randomBytes, webcrypto } from "node:crypto";
import {
  WORK_LEDGER_EVENT_TYPE,
  buildWorkEventAad,
  buildWorkItemAad,
  parseWorkLedgerSyncReceipt,
} from "@sikemux/protocol/work-ledger";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "vitest";

import type { Database } from "../src/db.ts";
import type { ServerExtension } from "../src/extension.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import {
  clientPeer,
  hostPeer,
  runApi,
  type Peer,
  type Running,
} from "./live.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ALICE = "user_wlAlice";
const BOB = "user_wlBob";
const CAROL = "user_wlCarol";

async function sealJson(
  keyBytes: Uint8Array,
  aad: string,
  payload: unknown,
): Promise<{ ciphertext: string; nonce: string }> {
  const nonce = randomBytes(12);
  const key = await webcrypto.subtle.importKey(
    "raw",
    keyBytes,
    { name: "AES-GCM" },
    false,
    ["encrypt"],
  );
  const plaintext = new TextEncoder().encode(JSON.stringify(payload));
  const encrypted = await webcrypto.subtle.encrypt(
    {
      name: "AES-GCM",
      iv: nonce,
      additionalData: new TextEncoder().encode(aad),
    },
    key,
    plaintext,
  );
  return {
    ciphertext: Buffer.from(encrypted).toString("base64url"),
    nonce: nonce.toString("base64url"),
  };
}

async function openJson(
  keyBytes: Uint8Array,
  aad: string,
  ciphertext: string,
  nonce: string,
): Promise<unknown> {
  const key = await webcrypto.subtle.importKey(
    "raw",
    keyBytes,
    { name: "AES-GCM" },
    false,
    ["decrypt"],
  );
  const decrypted = await webcrypto.subtle.decrypt(
    {
      name: "AES-GCM",
      iv: Buffer.from(nonce, "base64url"),
      additionalData: new TextEncoder().encode(aad),
    },
    key,
    Buffer.from(ciphertext, "base64url"),
  );
  return JSON.parse(new TextDecoder().decode(decrypted)) as unknown;
}

async function seedScopeEpoch(
  database: Database,
  scopeId: string,
  ownerUserId: string,
  memberUserIds: string[],
  epoch = 1,
): Promise<void> {
  await database.db
    .insertInto("scope_epochs")
    .values({
      scope_id: scopeId,
      epoch,
      owner_user_id: ownerUserId,
      share_history: true,
      rotate_required: false,
      org_recovery_slot: null,
      epoch_history_blob: null,
      created_by: ownerUserId,
    })
    .onConflict((oc) => oc.columns(["scope_id", "epoch"]).doNothing())
    .execute();

  for (const userId of [ownerUserId, ...memberUserIds]) {
    await database.db
      .insertInto("scope_members")
      .values({
        scope_id: scopeId,
        user_id: userId,
        role: userId === ownerUserId ? "owner" : "member",
        added_by: ownerUserId,
      })
      .onConflict((oc) =>
        oc.columns(["scope_id", "user_id"]).doUpdateSet({
          revoked_at: null,
          revoked_by: null,
        }),
      )
      .execute();
  }
}

describe("Canonical E2EE Work Ledger (/v1/work-ledger)", () => {
  let database: Database;
  let drop: () => Promise<void>;
  let app: ReturnType<typeof testApp>;
  let aliceHost: TestDevice;
  let aliceToken: string;
  let bobToken: string;
  let carolToken: string;
  let running: Running | null = null;
  const openPeers: Peer[] = [];

  beforeAll(async () => {
    ({ database, drop } = await migratedDatabase());
  });

  afterAll(async () => {
    await drop();
  });

  beforeEach(async () => {
    await emptyTables(database);
    app = testApp(database);
    aliceHost = await registered(app, ALICE, "host");
    await registered(app, BOB, "host");
    await registered(app, CAROL, "host");
    aliceToken = await sessionToken(ALICE);
    bobToken = await sessionToken(BOB);
    carolToken = await sessionToken(CAROL);
  });

  afterEach(async () => {
    while (openPeers.length > 0) {
      await openPeers.pop()?.close();
    }
    if (running) {
      await running.stop();
      running = null;
    }
  });

  it("stores only E2EE ciphertext, supports CAS updates, 409 conflicts, and idempotent events", async () => {
    const scopeId = "org:acme";
    await seedScopeEpoch(database, scopeId, ALICE, [BOB], 1);
    const scopeKey = randomBytes(32);

    const workId = "wk_01JWORKLEDGER001";
    const createAad = buildWorkItemAad({
      scopeId,
      epoch: 1,
      workId,
      version: 1,
    });
    const secretTitle = "Q4 vendor contract approval (CONFIDENTIAL)";
    const sealedV1 = await sealJson(scopeKey, createAad, {
      title: secretTitle,
      summary: "Review indemnity clause before Friday",
    });

    const initEventId = "ev_init_001";
    const initEventAad = buildWorkEventAad({
      scopeId,
      epoch: 1,
      workId,
      eventId: initEventId,
    });
    const sealedInitEvent = await sealJson(scopeKey, initEventAad, {
      body: "Created work item and assigned to Bob.",
    });

    const createPayload = JSON.stringify({
      workId,
      scopeId,
      epoch: 1,
      status: "open",
      ownerUserId: BOB,
      ciphertext: sealedV1.ciphertext,
      nonce: sealedV1.nonce,
      aad: createAad,
      initialEvent: {
        eventId: initEventId,
        kind: "created",
        ciphertext: sealedInitEvent.ciphertext,
        nonce: sealedInitEvent.nonce,
        aad: initEventAad,
      },
    });

    const createRes = await app.request("/v1/work-ledger/items", {
      method: "POST",
      headers: {
        authorization: hostAuthorization(
          aliceHost,
          "POST",
          "/v1/work-ledger/items",
          createPayload,
        ),
        "content-type": "application/json",
      },
      body: createPayload,
    });
    expect(createRes.status).toBe(201);
    expect(createRes.headers.get("etag")).toBe(`"wl:${workId}:1"`);
    const created = await body(createRes, "WorkLedgerItem");
    expect(created).toMatchObject({
      workId,
      scopeId,
      epoch: 1,
      version: 1,
      status: "open",
      creatorUserId: ALICE,
      ownerUserId: BOB,
      requesterUserId: ALICE,
      updatedByUserId: ALICE,
      updatedByDeviceId: aliceHost.key,
      latestEventSeq: 1,
    });

    // Verify zero plaintext exists in Postgres rows.
    const rawItemRows = await database.pool.query(
      "select ciphertext, aad from work_items where work_id = $1",
      [workId],
    );
    expect(rawItemRows.rows).toHaveLength(1);
    expect(JSON.stringify(rawItemRows.rows[0])).not.toContain("CONFIDENTIAL");
    expect(JSON.stringify(rawItemRows.rows[0])).not.toContain("indemnity");

    // Bob reads the canonical item and decrypts it with the shared ScopeEpoch key.
    const bobGet = await app.request(`/v1/work-ledger/items/${workId}`, {
      headers: { authorization: `Bearer ${bobToken}` },
    });
    expect(bobGet.status).toBe(200);
    expect(bobGet.headers.get("etag")).toBe(`"wl:${workId}:1"`);
    const fetched = await body(bobGet, "WorkLedgerItem");
    const openedV1 = await openJson(
      scopeKey,
      fetched.aad,
      fetched.ciphertext,
      fetched.nonce,
    );
    expect(openedV1).toEqual({
      title: secretTitle,
      summary: "Review indemnity clause before Friday",
    });

    // Bob transitions status to in_progress via CAS PATCH with If-Match.
    const v2Aad = buildWorkItemAad({
      scopeId,
      epoch: 1,
      workId,
      version: 2,
    });
    const sealedV2 = await sealJson(scopeKey, v2Aad, {
      title: secretTitle,
      summary: "Redlines prepared by legal.",
    });
    const patchRes = await app.request(`/v1/work-ledger/items/${workId}`, {
      method: "PATCH",
      headers: {
        authorization: `Bearer ${bobToken}`,
        "content-type": "application/json",
        "if-match": `"wl:${workId}:1"`,
      },
      body: JSON.stringify({
        expectedVersion: 1,
        epoch: 1,
        status: "in_progress",
        ciphertext: sealedV2.ciphertext,
        nonce: sealedV2.nonce,
        aad: v2Aad,
      }),
    });
    expect(patchRes.status).toBe(200);
    expect(patchRes.headers.get("etag")).toBe(`"wl:${workId}:2"`);
    const v2 = await body(patchRes, "WorkLedgerItem");
    expect(v2.version).toBe(2);
    expect(v2.status).toBe("in_progress");
    expect(v2.updatedByUserId).toBe(BOB);

    // Stale CAS update (expectedVersion: 1) fails with 409 carrying latest item snapshot.
    const staleRes = await app.request(`/v1/work-ledger/items/${workId}`, {
      method: "PATCH",
      headers: {
        authorization: `Bearer ${aliceToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        expectedVersion: 1,
        epoch: 1,
        status: "done",
        ciphertext: sealedV2.ciphertext,
        nonce: sealedV2.nonce,
        aad: v2Aad,
      }),
    });
    expect(staleRes.status).toBe(409);
    const conflict = await body(staleRes, "WorkLedgerConflictError");
    expect(conflict.conflict.expectedVersion).toBe(1);
    expect(conflict.conflict.currentVersion).toBe(2);
    expect(conflict.conflict.item.version).toBe(2);
    expect(conflict.conflict.item.status).toBe("in_progress");

    // Append an idempotent event with atomic CAS itemUpdate (v2 -> v3, needs_you).
    const decEventId = "ev_decision_002";
    const decEventAad = buildWorkEventAad({
      scopeId,
      epoch: 1,
      workId,
      eventId: decEventId,
    });
    const sealedDecEvent = await sealJson(scopeKey, decEventAad, {
      question: "Approve cap at 2x contract value?",
    });
    const v3Aad = buildWorkItemAad({
      scopeId,
      epoch: 1,
      workId,
      version: 3,
    });
    const sealedV3 = await sealJson(scopeKey, v3Aad, {
      title: secretTitle,
      summary: "Waiting on Alice decision for indemnity cap.",
    });

    const appendBody = JSON.stringify({
      eventId: decEventId,
      epoch: 1,
      kind: "decision_opened",
      ciphertext: sealedDecEvent.ciphertext,
      nonce: sealedDecEvent.nonce,
      aad: decEventAad,
      itemUpdate: {
        expectedVersion: 2,
        epoch: 1,
        status: "needs_you",
        ciphertext: sealedV3.ciphertext,
        nonce: sealedV3.nonce,
        aad: v3Aad,
      },
    });

    const appendRes1 = await app.request(
      `/v1/work-ledger/items/${workId}/events`,
      {
        method: "POST",
        headers: {
          authorization: `Bearer ${bobToken}`,
          "content-type": "application/json",
        },
        body: appendBody,
      },
    );
    expect(appendRes1.status).toBe(201);
    const appended1 = await body(appendRes1, "WorkLedgerEventAppendResponse");
    expect(appended1.deduplicated).toBe(false);
    expect(appended1.event.seq).toBe(2);
    expect(appended1.item.version).toBe(3);
    expect(appended1.item.status).toBe("needs_you");
    expect(appended1.item.latestEventSeq).toBe(2);

    // Retry the same eventId -> deduplicated: true, HTTP 200, no duplicate seq.
    const appendRes2 = await app.request(
      `/v1/work-ledger/items/${workId}/events`,
      {
        method: "POST",
        headers: {
          authorization: `Bearer ${bobToken}`,
          "content-type": "application/json",
        },
        body: appendBody,
      },
    );
    expect(appendRes2.status).toBe(200);
    const appended2 = await body(appendRes2, "WorkLedgerEventAppendResponse");
    expect(appended2.deduplicated).toBe(true);
    expect(appended2.event.seq).toBe(2);
    expect(appended2.item.version).toBe(3);

    // List events incrementally with afterSeq=1.
    const eventsRes = await app.request(
      `/v1/work-ledger/items/${workId}/events?afterSeq=1&limit=10`,
      { headers: { authorization: `Bearer ${aliceToken}` } },
    );
    expect(eventsRes.status).toBe(200);
    const eventsList = await body(eventsRes, "WorkLedgerEventListResponse");
    expect(eventsList.latestSeq).toBe(2);
    expect(eventsList.hasMore).toBe(false);
    expect(eventsList.events).toHaveLength(1);
    expect(eventsList.events[0]?.eventId).toBe(decEventId);

    // List scope items with filters.
    const listRes = await app.request(
      `/v1/work-ledger/scopes/${encodeURIComponent(scopeId)}/items?status=active&ownerUserId=${BOB}`,
      { headers: { authorization: `Bearer ${aliceToken}` } },
    );
    expect(listRes.status).toBe(200);
    const listed = await body(listRes, "WorkLedgerItemListResponse");
    expect(listed.items).toHaveLength(1);
    expect(listed.items[0]?.workId).toBe(workId);
  });

  it("enforces ScopeEpoch RBAC, canonical AAD, epoch monotonicity, and extension authorization", async () => {
    const scopeId = "org:beta";
    await seedScopeEpoch(database, scopeId, ALICE, [BOB], 1);
    await seedScopeEpoch(database, scopeId, ALICE, [BOB], 2);
    const scopeKey = randomBytes(32);

    const workId = "wk_01RBAC001";
    const badAad = buildWorkItemAad({
      scopeId,
      epoch: 2,
      workId,
      version: 99,
    });
    const sealedBad = await sealJson(scopeKey, badAad, { title: "Bad AAD" });

    // Non-canonical AAD is rejected.
    const badAadRes = await app.request("/v1/work-ledger/items", {
      method: "POST",
      headers: {
        authorization: `Bearer ${aliceToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        workId,
        scopeId,
        epoch: 2,
        ciphertext: sealedBad.ciphertext,
        nonce: sealedBad.nonce,
        aad: badAad,
      }),
    });
    expect(badAadRes.status).toBe(400);

    // Assigning outsider Carol as owner is forbidden.
    const goodAad = buildWorkItemAad({
      scopeId,
      epoch: 2,
      workId,
      version: 1,
    });
    const sealedGood = await sealJson(scopeKey, goodAad, { title: "Valid" });
    const outsiderOwnerRes = await app.request("/v1/work-ledger/items", {
      method: "POST",
      headers: {
        authorization: `Bearer ${aliceToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        workId,
        scopeId,
        epoch: 2,
        ownerUserId: CAROL,
        ciphertext: sealedGood.ciphertext,
        nonce: sealedGood.nonce,
        aad: goodAad,
      }),
    });
    expect(outsiderOwnerRes.status).toBe(403);

    // Valid create at epoch 2 succeeds.
    const createRes = await app.request("/v1/work-ledger/items", {
      method: "POST",
      headers: {
        authorization: `Bearer ${aliceToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        workId,
        scopeId,
        epoch: 2,
        ownerUserId: BOB,
        ciphertext: sealedGood.ciphertext,
        nonce: sealedGood.nonce,
        aad: goodAad,
      }),
    });
    expect(createRes.status).toBe(201);

    // Outsider Carol cannot read item, list scope, or read events.
    expect(
      (
        await app.request(`/v1/work-ledger/items/${workId}`, {
          headers: { authorization: `Bearer ${carolToken}` },
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await app.request(
          `/v1/work-ledger/scopes/${encodeURIComponent(scopeId)}/items`,
          { headers: { authorization: `Bearer ${carolToken}` } },
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await app.request(`/v1/work-ledger/items/${workId}/events`, {
          headers: { authorization: `Bearer ${carolToken}` },
        })
      ).status,
    ).toBe(403);

    // Epoch downgrade (epoch 2 -> epoch 1) is rejected.
    const downgradeAad = buildWorkItemAad({
      scopeId,
      epoch: 1,
      workId,
      version: 2,
    });
    const sealedDowngrade = await sealJson(scopeKey, downgradeAad, {
      title: "Downgrade",
    });
    const downgradeRes = await app.request(`/v1/work-ledger/items/${workId}`, {
      method: "PATCH",
      headers: {
        authorization: `Bearer ${bobToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        expectedVersion: 1,
        epoch: 1,
        ciphertext: sealedDowngrade.ciphertext,
        nonce: sealedDowngrade.nonce,
        aad: downgradeAad,
      }),
    });
    expect(downgradeRes.status).toBe(400);

    // Revoking Bob immediately denies Bob read/write access.
    await database.db
      .updateTable("scope_members")
      .set({ revoked_at: new Date(), revoked_by: ALICE })
      .where("scope_id", "=", scopeId)
      .where("user_id", "=", BOB)
      .execute();
    expect(
      (
        await app.request(`/v1/work-ledger/items/${workId}`, {
          headers: { authorization: `Bearer ${bobToken}` },
        })
      ).status,
    ).toBe(403);

    // ServerExtension cloudStateScope.authorize overrides scope_members cleanly.
    const extension: ServerExtension = {
      cloudStateScope: {
        authorize: async (_db, params) => {
          if (params.scopeId === "project:acme:launch") {
            return {
              allowed: params.userId === CAROL,
              role: "member",
              eligibleUserIds: [CAROL],
            };
          }
          return null;
        },
        listAuthorizedMembers: async (_db, sid) =>
          sid === "project:acme:launch"
            ? [{ userId: CAROL, role: "member" }]
            : null,
      },
    };
    const extApp = testApp(database, undefined, { extension });
    await seedScopeEpoch(database, "project:acme:launch", ALICE, [], 1);

    const extWorkId = "wk_01EXT001";
    const extAad = buildWorkItemAad({
      scopeId: "project:acme:launch",
      epoch: 1,
      workId: extWorkId,
      version: 1,
    });
    const sealedExt = await sealJson(scopeKey, extAad, { title: "Launch" });

    // Alice is denied by extension; Carol is allowed.
    expect(
      (
        await extApp.request("/v1/work-ledger/items", {
          method: "POST",
          headers: {
            authorization: `Bearer ${aliceToken}`,
            "content-type": "application/json",
          },
          body: JSON.stringify({
            workId: extWorkId,
            scopeId: "project:acme:launch",
            epoch: 1,
            ciphertext: sealedExt.ciphertext,
            nonce: sealedExt.nonce,
            aad: extAad,
          }),
        })
      ).status,
    ).toBe(403);

    expect(
      (
        await extApp.request("/v1/work-ledger/items", {
          method: "POST",
          headers: {
            authorization: `Bearer ${carolToken}`,
            "content-type": "application/json",
          },
          body: JSON.stringify({
            workId: extWorkId,
            scopeId: "project:acme:launch",
            epoch: 1,
            ciphertext: sealedExt.ciphertext,
            nonce: sealedExt.nonce,
            aad: extAad,
          }),
        })
      ).status,
    ).toBe(201);
  });

  it("delivers work_ledger.changed over /v1/live to every authorized scope member and excludes outsiders", async () => {
    const scopeId = "org:live-team";
    await seedScopeEpoch(database, scopeId, ALICE, [BOB], 1);
    const scopeKey = randomBytes(32);

    running = await runApi(database);
    const alicePhone = await registered(running.app, ALICE, "client");
    const aliceHostLive = await registered(running.app, ALICE, "host");
    const bobHostLive = await registered(running.app, BOB, "host");
    const carolHostLive = await registered(running.app, CAROL, "host");

    const aliceHostPeer = await hostPeer(running.url, aliceHostLive);
    const aliceClientPeer = await clientPeer(running.url, alicePhone, ALICE);
    const bobHostPeer = await hostPeer(running.url, bobHostLive);
    const carolHostPeer = await hostPeer(running.url, carolHostLive);
    openPeers.push(aliceHostPeer, aliceClientPeer, bobHostPeer, carolHostPeer);

    await Promise.all([
      aliceHostPeer.until("ready"),
      aliceClientPeer.until("ready"),
      bobHostPeer.until("ready"),
      carolHostPeer.until("ready"),
    ]);

    const workId = "wk_01LIVE001";
    const aad = buildWorkItemAad({
      scopeId,
      epoch: 1,
      workId,
      version: 1,
    });
    const sealed = await sealJson(scopeKey, aad, {
      title: "Launch announcement draft",
    });

    const startedAt = Date.now();
    const res = await running.app.request("/v1/work-ledger/items", {
      method: "POST",
      headers: {
        authorization: `Bearer ${aliceToken}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        workId,
        scopeId,
        epoch: 1,
        ownerUserId: BOB,
        ciphertext: sealed.ciphertext,
        nonce: sealed.nonce,
        aad,
      }),
    });
    expect(res.status).toBe(201);

    const nextWorkLedgerEvent = async (peer: Peer) => {
      for (;;) {
        const msg = await peer.until("events", 2000);
        const found = msg.events.find(
          (ev) => ev.type === WORK_LEDGER_EVENT_TYPE,
        );
        if (found) return found;
      }
    };

    const [aliceHostEv, aliceClientEv, bobHostEv] = await Promise.all([
      nextWorkLedgerEvent(aliceHostPeer),
      nextWorkLedgerEvent(aliceClientPeer),
      nextWorkLedgerEvent(bobHostPeer),
    ]);
    const elapsedMs = Date.now() - startedAt;
    expect(elapsedMs).toBeLessThan(2000);

    for (const ev of [aliceHostEv, aliceClientEv, bobHostEv]) {
      const receipt = parseWorkLedgerSyncReceipt(ev);
      expect(receipt).not.toBeNull();
      expect(receipt).toMatchObject({
        workId,
        scopeId,
        version: 1,
        eventSeq: 0,
        status: "open",
      });
    }

    // Outsider Carol receives no work_ledger.changed event.
    const carolMsgs = await carolHostPeer.quiet(250);
    const carolWorkEvents = carolMsgs.flatMap((msg) =>
      msg.type === "events"
        ? msg.events.filter((ev) => ev.type === WORK_LEDGER_EVENT_TYPE)
        : [],
    );
    expect(carolWorkEvents).toHaveLength(0);
  });
});
