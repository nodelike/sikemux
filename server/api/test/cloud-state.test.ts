import { randomBytes, randomUUID } from "node:crypto";
import type { PlanId } from "@sikemux/protocol";
import {
  arkFingerprintHex,
  bytesToBase64Url,
  computeContentHmac,
  createAssetSealCipher,
  derivePrfSlotKek,
  prfSlotAadString,
  unwrapArkWithPrfSlot,
  unwrapObjectDek,
  wrapArkWithPrfSlot,
  wrapObjectDek,
} from "@sikemux/protocol/cloud-state-crypto";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { computeKeyTransparencyHash } from "../src/cloud-state/store.ts";
import {
  sweepCloudState,
  TIER2_LIMIT_BYTES,
} from "../src/cloud-state/objects.ts";
import type { Database } from "../src/db.ts";
import { bodySha256, requestMessage } from "../src/devices/signature.ts";
import type { ServerExtension } from "../src/extension.ts";
import { RateLimiter } from "../src/limits.ts";
import { StashFiles } from "../src/stash/files.ts";
import { R2Client } from "../src/storage/r2.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  newDevice,
  signText,
  type TestDevice,
} from "./accounts.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ALICE = "user_cloud_alice";
const BOB = "user_cloud_bob";

const signedDeviceRequests = new Set<string>();
function deviceAuthorization(
  device: TestDevice,
  method: string,
  path: string,
  content = "",
): string {
  const sha = bodySha256(new TextEncoder().encode(content));
  let second = Math.floor(Date.now() / 1000);
  let header: string;
  do {
    const time = String(second--);
    const message = requestMessage("device", method, path, time, sha);
    header = `SikemuxDevice ${device.key}.${time}.${signText(device, message)}`;
  } while (signedDeviceRequests.has(header));
  signedDeviceRequests.add(header);
  return header;
}

function createMockR2() {
  const bucket = new Map<string, Uint8Array>();
  const keyFromUrl = (input: string) => {
    const url = new URL(input);
    // Path style: /<bucket>/<key...>
    const parts = url.pathname.split("/").slice(2);
    return parts.map(decodeURIComponent).join("/");
  };

  const mockFetch: typeof fetch = async (input, init) => {
    const url = typeof input === "string" ? input : input.toString();
    const method = (init?.method ?? "GET").toUpperCase();
    const key = keyFromUrl(url);

    if (method === "PUT") {
      const raw =
        init?.body instanceof Uint8Array
          ? new Uint8Array(init.body)
          : typeof init?.body === "string"
            ? new TextEncoder().encode(init.body)
            : new Uint8Array(await new Response(init?.body).arrayBuffer());
      bucket.set(key, raw);
      return new Response(null, { status: 200 });
    }
    if (method === "HEAD") {
      const data = bucket.get(key);
      if (!data) return new Response(null, { status: 404 });
      return new Response(null, {
        status: 200,
        headers: {
          "content-length": String(data.byteLength),
          "content-type": "application/octet-stream",
          etag: '"mock-etag"',
        },
      });
    }
    if (method === "GET") {
      const data = bucket.get(key);
      if (!data) return new Response(null, { status: 404 });
      return new Response(Buffer.from(data), {
        status: 200,
        headers: {
          "content-length": String(data.byteLength),
          "content-type": "application/octet-stream",
        },
      });
    }
    if (method === "DELETE") {
      bucket.delete(key);
      return new Response(null, { status: 204 });
    }
    return new Response(null, { status: 405 });
  };

  const r2 = new R2Client(
    {
      endpoint: "https://r2.test.local",
      bucket: "sikemux-test",
      accessKeyId: "test-access",
      secretAccessKey: "test-secret",
      publicOrigin: null,
    },
    { fetch: mockFetch },
  );

  return { r2, bucket, mockFetch };
}

let database: Database;
let drop: () => Promise<void>;
let aliceHost: TestDevice;
let alicePhone: TestDevice;
let aliceToken: string;
let bobToken: string;
let mockR2: ReturnType<typeof createMockR2>;
let currentPlan: PlanId = "free";
let app: ReturnType<typeof testApp>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query(
    "truncate key_transparency_log, scope_epochs, scope_members, cloud_state_objects, cloud_state_uploads, cloud_state_deltas, account_keybags, user_identity_keys cascade",
  );
  currentPlan = "free";
  mockR2 = createMockR2();
  const extension: ServerExtension = {
    async accountPlan() {
      return currentPlan;
    },
  };
  app = testApp(database, new RateLimiter(), {
    stash: new StashFiles({ key: randomBytes(32), r2: mockR2.r2 }),
    extension,
  });

  await database.db
    .insertInto("users")
    .values([{ id: ALICE }, { id: BOB }])
    .execute();

  aliceHost = newDevice();
  alicePhone = newDevice();
  await database.db
    .insertInto("devices")
    .values([
      {
        key: aliceHost.key,
        user_id: ALICE,
        role: "host",
        name: "Alice Mac",
        platform: "macos",
        channel: "nightly",
      },
      {
        key: alicePhone.key,
        user_id: ALICE,
        role: "client",
        name: "Alice iPhone",
        platform: "ios",
        channel: "stable",
      },
    ])
    .execute();

  aliceToken = await sessionToken(ALICE);
  bobToken = await sessionToken(BOB);
});

afterAll(async () => {
  await drop();
});

function bearerReq(
  path: string,
  token: string,
  init: { method?: string; json?: unknown } = {},
) {
  return app.request(path, {
    method: init.method ?? "GET",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
    },
    ...(init.json === undefined ? {} : { body: JSON.stringify(init.json) }),
  });
}

describe("Cloud State Wave 1B API", () => {
  it("accepts host, device, and session principals on /v1/cloud-state while keeping /v1/vault host-only", async () => {
    // 1. Web session & phone device are strictly rejected on /v1/vault and /v1/vault/personal.
    const vaultBySession = await bearerReq("/v1/vault", aliceToken);
    expect(vaultBySession.status).toBe(403);

    const personalVaultBySession = await bearerReq(
      "/v1/vault/personal",
      aliceToken,
    );
    expect(personalVaultBySession.status).toBe(403);

    const vaultByDevice = await app.request("/v1/vault", {
      method: "GET",
      headers: {
        authorization: deviceAuthorization(alicePhone, "GET", "/v1/vault"),
      },
    });
    expect(vaultByDevice.status).toBe(401);

    // 2. Host, phone device, and web session all work on /v1/cloud-state/*.
    const ark = randomBytes(32);
    const prfOutput = randomBytes(32);
    const prfSalt = randomBytes(32);
    const slotId = randomUUID();
    const kek = await derivePrfSlotKek(prfOutput, prfSalt, {
      userId: ALICE,
      slotId,
    });
    const wrappedArk = await wrapArkWithPrfSlot(ark, kek, {
      userId: ALICE,
      slotId,
      slotType: "prf",
    });

    const putPayload = JSON.stringify({
      expectedVersion: 0,
      arkFingerprint: await arkFingerprintHex(ark),
      slots: [
        {
          id: slotId,
          slotType: "prf",
          slotRef: "cred_passkey_1",
          wrappedArk,
          kdfParams: {
            algorithm: "hkdf-sha256",
            salt: bytesToBase64Url(prfSalt),
            prfCredentialId: "cred_passkey_1",
          },
          aadContext: prfSlotAadString({
            userId: ALICE,
            slotId,
            slotType: "prf",
          }),
        },
      ],
    });

    // Created by host
    const hostPut = await app.request("/v1/cloud-state/keybag", {
      method: "PUT",
      headers: {
        authorization: hostAuthorization(
          aliceHost,
          "PUT",
          "/v1/cloud-state/keybag",
          putPayload,
        ),
        "content-type": "application/json",
      },
      body: putPayload,
    });
    expect(hostPut.status).toBe(201);
    const created = await body(hostPut, "AccountKeybag");
    expect(created.version).toBe(1);

    // Read by phone (SikemuxDevice)
    const phoneGet = await app.request("/v1/cloud-state/keybag", {
      method: "GET",
      headers: {
        authorization: deviceAuthorization(
          alicePhone,
          "GET",
          "/v1/cloud-state/keybag",
        ),
      },
    });
    expect(phoneGet.status).toBe(200);
    const phoneBag = await body(phoneGet, "AccountKeybag");
    expect(phoneBag.slots).toHaveLength(1);

    // Read by web session (Bearer) and decrypt ARK via WebCrypto PrfSlot
    const webGet = await bearerReq("/v1/cloud-state/keybag", aliceToken);
    expect(webGet.status).toBe(200);
    const webBag = await body(webGet, "AccountKeybag");
    const prfSlot = webBag.slots[0];
    expect(prfSlot).toBeDefined();
    if (!prfSlot) throw new Error("missing prf slot");
    const unwrappedArk = await unwrapArkWithPrfSlot(prfSlot.wrappedArk, kek, {
      userId: ALICE,
      slotId: prfSlot.id,
      slotType: prfSlot.slotType,
    });
    expect(Buffer.compare(unwrappedArk, ark)).toBe(0);

    // Add device, recovery, passphrase, and web_session slots, then revoke one.
    for (const slotType of [
      "device",
      "recovery",
      "passphrase",
      "web_session",
    ] as const) {
      const addRes = await bearerReq(
        "/v1/cloud-state/keybag/slots",
        aliceToken,
        {
          method: "POST",
          json: {
            id: randomUUID(),
            slotType,
            slotRef: `ref_${slotType}`,
            wrappedArk,
            kdfParams: {
              algorithm: "argon2id",
              memoryKib: 65536,
              iterations: 3,
            },
            aadContext: `sikemux-cloud-state|keybag-slot|v1|${ALICE}|${slotType}`,
          },
        },
      );
      expect(addRes.status).toBe(201);
    }

    const delRes = await bearerReq(
      `/v1/cloud-state/keybag/slots/${slotId}`,
      aliceToken,
      { method: "DELETE" },
    );
    expect(delRes.status).toBe(204);

    // Version conflict on stale expectedVersion
    const stalePut = await bearerReq("/v1/cloud-state/keybag", aliceToken, {
      method: "PUT",
      json: JSON.parse(putPayload),
    });
    expect(stalePut.status).toBe(409);
  });

  it("manages generic scope epochs, member wraps, immediate ACL revocation, and hash-chained Key Transparency log", async () => {
    // Publish identity keys for Alice and Bob
    const pubKey = (tag: string) =>
      Buffer.from(`pub_${tag}_0123456789abcdef`).toString("base64url");

    const aliceKey1 = await bearerReq(
      "/v1/cloud-state/identity-key",
      aliceToken,
      {
        method: "PUT",
        json: {
          expectedVersion: 0,
          ed25519Pub: pubKey("alice_ed_v1"),
          x25519Pub: pubKey("alice_x_v1"),
          pqPub: null,
          bindingSignature: pubKey("alice_sig_v1"),
        },
      },
    );
    expect(aliceKey1.status).toBe(201);

    const bobKey1 = await bearerReq("/v1/cloud-state/identity-key", bobToken, {
      method: "PUT",
      json: {
        expectedVersion: 0,
        ed25519Pub: pubKey("bob_ed_v1"),
        x25519Pub: pubKey("bob_x_v1"),
        pqPub: pubKey("bob_pq_v1"),
        bindingSignature: pubKey("bob_sig_v1"),
      },
    });
    expect(bobKey1.status).toBe(201);

    // Alice can fetch Bob's published identity key
    const fetchBobKey = await bearerReq(
      `/v1/cloud-state/identity-keys/${BOB}`,
      aliceToken,
    );
    expect(fetchBobKey.status).toBe(200);
    expect((await body(fetchBobKey, "UserIdentityKey")).keyVersion).toBe(1);

    // Generic scopes: org:*, space:*, project:*, personal:* (Rule #134: zero hardcoded departments)
    for (const scopeId of [
      `personal:${ALICE}`,
      "space:space_alpha",
      "project:proj_beta",
    ]) {
      const res = await bearerReq(
        `/v1/cloud-state/scopes/${encodeURIComponent(scopeId)}/epochs`,
        aliceToken,
        {
          method: "POST",
          json: {
            epoch: 1,
            shareHistory: true,
            orgRecoverySlot: null,
            epochHistoryBlob: null,
            wraps: [
              {
                memberUserId: ALICE,
                recipientKeyVersion: 1,
                wrappedEpochKey: randomBytes(48).toString("base64url"),
              },
            ],
          },
        },
      );
      expect(res.status).toBe(201);
    }

    // Bob cannot access Alice's personal scope
    const bobPersonal = await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(`personal:${ALICE}`)}/epochs`,
      bobToken,
    );
    expect(bobPersonal.status).toBe(403);

    // Org scope with Alice + Bob + orgRecoverySlot
    const orgScope = "org:org_frontier_team";
    const createEpoch1 = await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs`,
      aliceToken,
      {
        method: "POST",
        json: {
          epoch: 1,
          shareHistory: true,
          orgRecoverySlot: randomBytes(64).toString("base64url"),
          epochHistoryBlob: null,
          wraps: [
            {
              memberUserId: ALICE,
              recipientKeyVersion: 1,
              wrappedEpochKey: randomBytes(48).toString("base64url"),
            },
          ],
        },
      },
    );
    expect(createEpoch1.status).toBe(201);

    // Upload Bob's wrap to epoch 1
    const addBobWrap = await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs/1/wraps`,
      aliceToken,
      {
        method: "PUT",
        json: {
          wraps: [
            {
              memberUserId: BOB,
              recipientKeyVersion: 1,
              wrappedEpochKey: randomBytes(48).toString("base64url"),
            },
          ],
        },
      },
    );
    expect(addBobWrap.status).toBe(200);
    expect((await body(addBobWrap, "ScopeEpoch")).memberCount).toBe(2);

    // Bob can read epoch 1 & his own wrap
    const bobReadsEpoch = await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs`,
      bobToken,
    );
    expect(bobReadsEpoch.status).toBe(200);
    expect((await body(bobReadsEpoch, "ScopeEpoch")).myWrap?.memberUserId).toBe(
      BOB,
    );

    // Bob rotates his identity key -> recorded in orgScope Key Transparency log
    const bobKey2 = await bearerReq("/v1/cloud-state/identity-key", bobToken, {
      method: "PUT",
      json: {
        expectedVersion: 1,
        ed25519Pub: pubKey("bob_ed_v2"),
        x25519Pub: pubKey("bob_x_v2"),
        pqPub: pubKey("bob_pq_v2"),
        bindingSignature: pubKey("bob_sig_v2"),
      },
    });
    expect(bobKey2.status).toBe(200);

    // Alice revokes Bob -> immediate ACL cutoff + rotateRequired = true
    const revokeRes = await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/revoke`,
      aliceToken,
      {
        method: "POST",
        json: { memberUserId: BOB },
      },
    );
    expect(revokeRes.status).toBe(200);
    const revokeResult = await body(revokeRes, "ScopeMemberRevokeResult");
    expect(revokeResult.rotateRequired).toBe(true);
    expect(revokeResult.epoch).toBe(1);

    // Immediate ACL cutoff for Bob on epoch & transparency log
    expect(
      (
        await bearerReq(
          `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs`,
          bobToken,
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await bearerReq(
          `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/transparency-log`,
          bobToken,
        )
      ).status,
    ).toBe(403);

    // Alice sees rotateRequired: true on epoch 1 and rotates to epoch 2
    const epoch1AfterRevoke = await body(
      await bearerReq(
        `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs`,
        aliceToken,
      ),
      "ScopeEpoch",
    );
    expect(epoch1AfterRevoke.rotateRequired).toBe(true);

    const epoch2 = await body(
      await bearerReq(
        `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/epochs`,
        aliceToken,
        {
          method: "POST",
          json: {
            epoch: 2,
            shareHistory: false,
            orgRecoverySlot: null,
            epochHistoryBlob: randomBytes(64).toString("base64url"),
            wraps: [
              {
                memberUserId: ALICE,
                recipientKeyVersion: 1,
                wrappedEpochKey: randomBytes(48).toString("base64url"),
              },
            ],
          },
        },
      ),
      "ScopeEpoch",
    );
    expect(epoch2.epoch).toBe(2);
    expect(epoch2.rotateRequired).toBe(false);

    // Verify append-only hash-chained Key Transparency log: bind(alice), bind(bob), rotate(bob), revoke(bob)
    const ktLog = await body(
      await bearerReq(
        `/v1/cloud-state/scopes/${encodeURIComponent(orgScope)}/transparency-log`,
        aliceToken,
      ),
      "KeyTransparencyLog",
    );
    expect(ktLog.entries.map((e) => `${e.eventType}:${e.userId}`)).toEqual([
      `bind:${ALICE}`,
      `bind:${BOB}`,
      `rotate:${BOB}`,
      `revoke:${BOB}`,
    ]);
    let expectedPrev = "0".repeat(64);
    for (const entry of ktLog.entries) {
      expect(entry.prevHash).toBe(expectedPrev);
      const recomputed = computeKeyTransparencyHash({
        prevHash: entry.prevHash,
        scopeId: entry.scopeId,
        userId: entry.userId,
        eventType: entry.eventType,
        keyVersion: entry.keyVersion,
        ed25519Pub: entry.ed25519Pub,
        x25519Pub: entry.x25519Pub,
        pqPub: entry.pqPub,
        bindingSignature: entry.bindingSignature,
        actorUserId: entry.actorUserId,
      });
      expect(entry.entryHash).toBe(recomputed);
      expectedPrev = entry.entryHash;
    }
  });

  it("uploads, reads, compacts hot deltas, enforces Tier 2 quota, and instantly crypto-shreds objects", async () => {
    const scopeId = `personal:${ALICE}`;
    await bearerReq(
      `/v1/cloud-state/scopes/${encodeURIComponent(scopeId)}/epochs`,
      aliceToken,
      {
        method: "POST",
        json: {
          epoch: 1,
          shareHistory: true,
          orgRecoverySlot: null,
          epochHistoryBlob: null,
          wraps: [
            {
              memberUserId: ALICE,
              recipientKeyVersion: 1,
              wrappedEpochKey: randomBytes(48).toString("base64url"),
            },
          ],
        },
      },
    );

    // Encrypt a real AssetSeal object using WebCrypto
    const scopeEpochKey = randomBytes(32);
    const objectDek = randomBytes(32);
    const objectId = randomUUID();
    const plaintext = new TextEncoder().encode(
      JSON.stringify({ kind: "brain_thread", turns: ["hello cloud state"] }),
    );
    const cipher = await createAssetSealCipher({
      objectDek,
      objectId,
      scopeId,
      epoch: 1,
    });
    const ciphertext = await cipher.sealBytes(plaintext);
    const wrappedDek = await wrapObjectDek(objectDek, scopeEpochKey, {
      objectId,
      scopeId,
      epoch: 1,
    });
    const contentHmac = await computeContentHmac(objectDek, ciphertext);

    // 1. Start presigned R2 upload
    const startRes = await bearerReq(
      "/v1/cloud-state/objects/upload-start",
      aliceToken,
      {
        method: "POST",
        json: {
          objectId,
          scopeId,
          tier: "brain",
          epoch: 1,
          sizeBytes: ciphertext.byteLength,
        },
      },
    );
    expect(startRes.status).toBe(201);
    const ticket = await body(startRes, "CloudStateObjectUploadTicket");

    // 2. Client PUTs ciphertext directly to R2 via presigned URL
    const r2PutRes = await mockR2.mockFetch(ticket.uploadUrl, {
      method: "PUT",
      headers: { "content-type": "application/octet-stream" },
      body: ciphertext,
    });
    expect(r2PutRes.status).toBe(200);

    // 3. Commit upload
    const commitRes = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: ticket.uploadId,
          wrappedDek,
          contentHmac,
        },
      },
    );
    expect(commitRes.status).toBe(200);
    const committed = await body(commitRes, "CloudStateObjectMeta");
    expect(committed.sizeBytes).toBe(ciphertext.byteLength);
    expect(committed.ttlExpiresAt).toBeNull();
    // Strictly PII-free contract: no title, name, email, or plaintext metadata fields
    expect(Object.keys(committed).sort()).toEqual([
      "contentHmac",
      "createdAt",
      "epoch",
      "objectId",
      "r2Key",
      "scopeId",
      "sizeBytes",
      "tier",
      "ttlExpiresAt",
      "updatedAt",
      "wrappedDek",
    ]);

    // 4. Append hot turn deltas to Postgres buffer & read them back
    const d1 = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${objectId}/deltas`,
        aliceToken,
        {
          method: "POST",
          json: {
            epoch: 1,
            sealedDelta: randomBytes(40).toString("base64url"),
          },
        },
      ),
      "CloudStateDelta",
    );
    const d2 = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${objectId}/deltas`,
        aliceToken,
        {
          method: "POST",
          json: {
            epoch: 1,
            sealedDelta: randomBytes(48).toString("base64url"),
          },
        },
      ),
      "CloudStateDelta",
    );
    expect([d1.seq, d2.seq]).toEqual([1, 2]);

    const after1 = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${objectId}/deltas?afterSeq=1`,
        aliceToken,
      ),
      "CloudStateDeltaList",
    );
    expect(after1.deltas.map((d) => d.seq)).toEqual([2]);

    // 5. GET object -> verify presigned GET URL decrypts back to exact plaintext
    const got = await body(
      await bearerReq(`/v1/cloud-state/objects/${objectId}`, aliceToken),
      "CloudStateObjectGet",
    );
    expect(got.uncompactedDeltaCount).toBe(2);
    const downloaded = new Uint8Array(
      await (await mockR2.mockFetch(got.downloadUrl)).arrayBuffer(),
    );
    const recoveredDek = await unwrapObjectDek(
      got.object.wrappedDek,
      scopeEpochKey,
      {
        objectId,
        scopeId,
        epoch: 1,
      },
    );
    const readCipher = await createAssetSealCipher({
      objectDek: recoveredDek,
      objectId,
      scopeId,
      epoch: 1,
    });
    expect(
      new TextDecoder().decode(await readCipher.openBytes(downloaded)),
    ).toBe(new TextDecoder().decode(plaintext));

    // 6. Batched compaction: upload compacted snapshot to R2, swap pointer & purge PG deltas
    const compactedPlain = new TextEncoder().encode(
      JSON.stringify({
        kind: "brain_thread",
        turns: ["hello cloud state", "turn 2", "turn 3"],
      }),
    );
    const compactedCipher = await cipher.sealBytes(compactedPlain);
    const compactHmac = await computeContentHmac(objectDek, compactedCipher);
    const compactTicket = await body(
      await bearerReq("/v1/cloud-state/objects/upload-start", aliceToken, {
        method: "POST",
        json: {
          objectId,
          scopeId,
          tier: "brain",
          epoch: 1,
          sizeBytes: compactedCipher.byteLength,
        },
      }),
      "CloudStateObjectUploadTicket",
    );
    await mockR2.mockFetch(compactTicket.uploadUrl, {
      method: "PUT",
      body: compactedCipher,
    });
    const compactResult = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${objectId}/compact`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: compactTicket.uploadId,
            epoch: 1,
            wrappedDek,
            contentHmac: compactHmac,
            upToSeq: 2,
          },
        },
      ),
      "CloudStateCompactResult",
    );
    expect(compactResult.compactedDeltas).toBe(2);
    expect(compactResult.previousR2Deleted).toBe(true);
    expect(mockR2.bucket.has(ticket.r2Key)).toBe(false);
    expect(mockR2.bucket.has(compactTicket.r2Key)).toBe(true);

    const deltasAfterCompact = await body(
      await bearerReq(`/v1/cloud-state/objects/${objectId}/deltas`, aliceToken),
      "CloudStateDeltaList",
    );
    expect(deltasAfterCompact.deltas).toHaveLength(0);

    // 7. Plan quota enforcement: Free Tier 2 cap (1 GiB) rejects overflow with 413; Team allows it; Brain unlimited
    const quotaFree = await body(
      await bearerReq("/v1/cloud-state/quota", aliceToken),
      "CloudStateQuota",
    );
    expect(quotaFree.plan).toBe("free");
    expect(quotaFree.brainUnlimited).toBe(true);
    expect(quotaFree.tier2LimitBytes).toBe(TIER2_LIMIT_BYTES.free);
    expect(quotaFree.tier2DefaultTtlDays).toBe(30);

    const overFreeTier2 = await bearerReq(
      "/v1/cloud-state/objects/upload-start",
      aliceToken,
      {
        method: "POST",
        json: {
          scopeId,
          tier: "archive",
          epoch: 1,
          sizeBytes: TIER2_LIMIT_BYTES.free + 1,
        },
      },
    );
    expect(overFreeTier2.status).toBe(413);

    // Free Tier 2 archive gets a 30-day default TTL automatically
    const archiveTicket = await body(
      await bearerReq("/v1/cloud-state/objects/upload-start", aliceToken, {
        method: "POST",
        json: {
          scopeId,
          tier: "archive",
          epoch: 1,
          sizeBytes: ciphertext.byteLength,
        },
      }),
      "CloudStateObjectUploadTicket",
    );
    await mockR2.mockFetch(archiveTicket.uploadUrl, {
      method: "PUT",
      body: ciphertext,
    });
    const archiveMeta = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${archiveTicket.objectId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: archiveTicket.uploadId,
            wrappedDek,
            contentHmac,
          },
        },
      ),
      "CloudStateObjectMeta",
    );
    expect(archiveMeta.ttlExpiresAt).not.toBeNull();

    // Promoted research source blob (tier: "media", noExpiry: true) on Free plan gets ttlExpiresAt === null
    const sourceTicket = await body(
      await bearerReq("/v1/cloud-state/objects/upload-start", aliceToken, {
        method: "POST",
        json: {
          scopeId,
          tier: "media",
          epoch: 1,
          sizeBytes: ciphertext.byteLength,
        },
      }),
      "CloudStateObjectUploadTicket",
    );
    await mockR2.mockFetch(sourceTicket.uploadUrl, {
      method: "PUT",
      body: ciphertext,
    });
    const sourceMeta = await body(
      await bearerReq(
        `/v1/cloud-state/objects/${sourceTicket.objectId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: sourceTicket.uploadId,
            wrappedDek,
            contentHmac,
            noExpiry: true,
          },
        },
      ),
      "CloudStateObjectMeta",
    );
    expect(sourceMeta.ttlExpiresAt).toBeNull();

    // Upgrading to Team allows > 1 GiB Tier 2 upload ticket
    currentPlan = "team";
    const overFreeOnTeam = await bearerReq(
      "/v1/cloud-state/objects/upload-start",
      aliceToken,
      {
        method: "POST",
        json: {
          scopeId,
          tier: "media",
          epoch: 1,
          sizeBytes: TIER2_LIMIT_BYTES.free + 1024,
        },
      },
    );
    expect(overFreeOnTeam.status).toBe(201);

    // 8. Instant crypto-shredding DELETE: nulls wrapped_dek immediately + deletes R2 blob
    const delResult = await body(
      await bearerReq(`/v1/cloud-state/objects/${objectId}`, aliceToken, {
        method: "DELETE",
      }),
      "CloudStateObjectDeleteResult",
    );
    expect(delResult.r2Deleted).toBe(true);
    expect(mockR2.bucket.has(compactTicket.r2Key)).toBe(false);

    // Verify directly in Postgres that wrapped_dek is NULL and deleted_at is set
    const dbRow = await database.db
      .selectFrom("cloud_state_objects")
      .select(["wrapped_dek", "deleted_at", "r2_deleted_at"])
      .where("object_id", "=", objectId)
      .executeTakeFirstOrThrow();
    expect(dbRow.wrapped_dek).toBeNull();
    expect(dbRow.deleted_at).not.toBeNull();
    expect(dbRow.r2_deleted_at).not.toBeNull();

    // Subsequent GET returns 404
    expect(
      (await bearerReq(`/v1/cloud-state/objects/${objectId}`, aliceToken))
        .status,
    ).toBe(404);

    // Sweep expires TTL objects cleanly
    await database.db
      .updateTable("cloud_state_objects")
      .set({ ttl_expires_at: new Date(Date.now() - 60_000) })
      .where("object_id", "=", archiveTicket.objectId)
      .execute();
    const swept = await sweepCloudState(database.db, mockR2.r2, log);
    expect(swept.shreddedExpired).toBe(1);
    expect(swept.deletedR2).toBe(1);
    expect(mockR2.bucket.has(archiveTicket.r2Key)).toBe(false);
    expect(mockR2.bucket.has(sourceTicket.r2Key)).toBe(true);
  });

  it("enforces cloudStateScope extension authorization, eligible wrap validation, and GET /scopes/:scopeId/members", async () => {
    const CAROL = "user_cloud_carol_guest";
    await database.db
      .insertInto("users")
      .values([{ id: CAROL }])
      .execute();
    const carolToken = await sessionToken(CAROL);

    const projectScope = "project:org-1:proj-secret";
    // Dynamic ACL controlled by the extension (simulates EE `ee_org_project_grants` with `assigned_only`):
    // Alice (owner/lead) + Carol (granted guest) have access; Bob (unassigned org member) does NOT.
    let authorized = new Map<
      string,
      { role: "owner" | "member"; canWrite: boolean; canManage: boolean }
    >([
      [ALICE, { role: "owner", canWrite: true, canManage: true }],
      [CAROL, { role: "member", canWrite: true, canManage: false }],
    ]);

    const extApp = testApp(database, new RateLimiter(), {
      stash: new StashFiles({ key: randomBytes(32), r2: mockR2.r2 }),
      extension: {
        async accountPlan() {
          return "team";
        },
        cloudStateScope: {
          async authorize(_db, { scopeId, userId, action }) {
            if (scopeId !== projectScope) return null;
            const entry = authorized.get(userId);
            if (!entry) return { allowed: false, role: "member" };
            const allowed =
              action === "read"
                ? true
                : action === "write" || action === "bootstrap"
                  ? entry.canWrite
                  : entry.canManage;
            return {
              allowed,
              role: entry.role,
              eligibleUserIds: [...authorized.keys()],
            };
          },
          async listAuthorizedMembers(_db, scopeId) {
            if (scopeId !== projectScope) return null;
            return [...authorized.entries()].map(([userId, entry]) => ({
              userId,
              role: entry.role,
            }));
          },
        },
      },
    });

    const req = (
      path: string,
      token: string,
      init: { method?: string; json?: unknown } = {},
    ) =>
      extApp.request(path, {
        method: init.method ?? "GET",
        headers: {
          authorization: `Bearer ${token}`,
          "content-type": "application/json",
        },
        ...(init.json === undefined ? {} : { body: JSON.stringify(init.json) }),
      });

    // Publish identity keys for Alice, Bob, and Carol.
    for (const [token, tag] of [
      [aliceToken, "alice"],
      [bobToken, "bob"],
      [carolToken, "carol"],
    ] as const) {
      const res = await req("/v1/cloud-state/identity-key", token, {
        method: "PUT",
        json: {
          ed25519Pub: `ed25519_pub_${tag}_${"a".repeat(32)}`,
          x25519Pub: `x25519_pub_${tag}_${"b".repeat(32)}`,
          pqPub: null,
          bindingSignature: `sig_${tag}_${"c".repeat(64)}`,
        },
      });
      expect(res.status).toBe(201);
    }

    // Before epoch creation, Alice lists authorized members (Alice + Carol, NOT Bob).
    const preMembers = await body(
      await req(
        `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/members`,
        aliceToken,
      ),
      "ScopeMemberList",
    );
    expect(preMembers.latestEpoch).toBeNull();
    expect(preMembers.members.map((m) => m.userId).sort()).toEqual(
      [ALICE, CAROL].sort(),
    );
    expect(
      preMembers.members.every((m) => m.hasCurrentEpochWrap === false),
    ).toBe(true);

    // Unassigned Bob is blocked from listing members or reading epochs.
    expect(
      (
        await req(
          `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/members`,
          bobToken,
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await req(
          `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs`,
          bobToken,
        )
      ).status,
    ).toBe(403);

    // Attempting to wrap an epoch key for unauthorized Bob is rejected with 403.
    const badWrapRes = await req(
      `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs`,
      aliceToken,
      {
        method: "POST",
        json: {
          epoch: 1,
          shareHistory: false,
          orgRecoverySlot: null,
          epochHistoryBlob: null,
          wraps: [
            {
              memberUserId: ALICE,
              recipientKeyVersion: 1,
              wrappedEpochKey: `wrap_alice_${"1".repeat(32)}`,
            },
            {
              memberUserId: BOB,
              recipientKeyVersion: 1,
              wrappedEpochKey: `wrap_bob_${"2".repeat(32)}`,
            },
          ],
        },
      },
    );
    expect(badWrapRes.status).toBe(403);

    // Alice creates epoch 1 wrapping Alice only first; Carol shows `hasCurrentEpochWrap = false`.
    const ep1Res = await req(
      `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs`,
      aliceToken,
      {
        method: "POST",
        json: {
          epoch: 1,
          shareHistory: false,
          orgRecoverySlot: null,
          epochHistoryBlob: null,
          wraps: [
            {
              memberUserId: ALICE,
              recipientKeyVersion: 1,
              wrappedEpochKey: `wrap_alice_${"1".repeat(32)}`,
            },
          ],
        },
      },
    );
    expect(ep1Res.status).toBe(201);

    const midMembers = await body(
      await req(
        `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/members`,
        aliceToken,
      ),
      "ScopeMemberList",
    );
    expect(midMembers.latestEpoch).toBe(1);
    expect(
      midMembers.members.find((m) => m.userId === ALICE)?.hasCurrentEpochWrap,
    ).toBe(true);
    expect(
      midMembers.members.find((m) => m.userId === CAROL)?.hasCurrentEpochWrap,
    ).toBe(false);

    // Alice backfills Carol's wrap on epoch 1 -> Carol can now read epoch 1 & hasCurrentEpochWrap = true.
    const backfillRes = await req(
      `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs/1/wraps`,
      aliceToken,
      {
        method: "PUT",
        json: {
          wraps: [
            {
              memberUserId: CAROL,
              recipientKeyVersion: 1,
              wrappedEpochKey: `wrap_carol_${"3".repeat(32)}`,
            },
          ],
        },
      },
    );
    expect(backfillRes.status).toBe(200);

    const carolEpoch = await body(
      await req(
        `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs`,
        carolToken,
      ),
      "ScopeEpoch",
    );
    expect(carolEpoch.epoch).toBe(1);
    expect(carolEpoch.myWrap?.memberUserId).toBe(CAROL);

    const postMembers = await body(
      await req(
        `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/members`,
        carolToken,
      ),
      "ScopeMemberList",
    );
    expect(
      postMembers.members.find((m) => m.userId === CAROL)?.hasCurrentEpochWrap,
    ).toBe(true);

    // Revoking Carol removes her from authorized set -> immediate 403 on epochs & members.
    authorized = new Map([
      [ALICE, { role: "owner", canWrite: true, canManage: true }],
    ]);
    expect(
      (
        await req(
          `/v1/cloud-state/scopes/${encodeURIComponent(projectScope)}/epochs`,
          carolToken,
        )
      ).status,
    ).toBe(403);
  });
});
