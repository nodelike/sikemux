import { randomBytes, randomUUID } from "node:crypto";
import type { PlanId } from "@sikemux/protocol";
import {
  arkFingerprintHex,
  bytesToBase64Url,
  computeContentHmac,
  createAssetSealCipher,
  derivePrfSlotKek,
  openChunkedEnvelope,
  prfSlotContextString,
  sealChunkedEnvelope,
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
import { APP_ORIGIN, body, log, testApp } from "./support.ts";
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
  init: {
    method?: string;
    json?: unknown;
    headers?: Record<string, string>;
  } = {},
) {
  return app.request(path, {
    method: init.method ?? "GET",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      ...init.headers,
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
    const prfCtx = {
      account: ALICE,
      generation: 1,
      credentialId: "cred_passkey_1",
    };
    const kek = await derivePrfSlotKek(prfOutput, prfSalt, prfCtx);
    const wrappedArk = await wrapArkWithPrfSlot(ark, kek, prfCtx);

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
          aadContext: prfSlotContextString(prfCtx),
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
      account: ALICE,
      generation: 1,
      credentialId: prfSlot.slotRef ?? "cred_passkey_1",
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
    const blobId = "blob_brain_01";
    const cipher = await createAssetSealCipher({
      objectDek,
      objectId,
      scopeId,
      blobId,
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
    expect(committed.version).toBe(1);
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
      "version",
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
      blobId,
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

  it("enforces atomic optimistic CAS on object create, update, compact, delete, and concurrent races with authoritative 409 state", async () => {
    const scopeId = `personal:${ALICE}`;
    const bobScopeId = `personal:${BOB}`;
    for (const [token, userId, sid] of [
      [aliceToken, ALICE, scopeId],
      [bobToken, BOB, bobScopeId],
    ] as const) {
      const epRes = await bearerReq(
        `/v1/cloud-state/scopes/${encodeURIComponent(sid)}/epochs`,
        token,
        {
          method: "POST",
          json: {
            epoch: 1,
            shareHistory: true,
            orgRecoverySlot: null,
            epochHistoryBlob: null,
            wraps: [
              {
                memberUserId: userId,
                recipientKeyVersion: 1,
                wrappedEpochKey: randomBytes(48).toString("base64url"),
              },
            ],
          },
        },
      );
      expect(epRes.status).toBe(201);
    }

    const scopeEpochKey = randomBytes(32);

    async function stageEncryptedObject(params: {
      token: string;
      scopeId: string;
      objectId: string;
      payload: unknown;
      expectedVersion?: number;
      ifMatch?: string;
    }) {
      const objectDek = randomBytes(32);
      const plaintext = new TextEncoder().encode(
        JSON.stringify(params.payload),
      );
      const { envelope, contentHmac } = await sealChunkedEnvelope({
        objectDek,
        scopeId: params.scopeId,
        objectId: params.objectId,
        blobId: `blob_${randomUUID().slice(0, 8)}`,
        plaintext,
      });
      const wrappedDek = await wrapObjectDek(objectDek, scopeEpochKey, {
        objectId: params.objectId,
        scopeId: params.scopeId,
        epoch: 1,
      });
      const startRes = await bearerReq(
        "/v1/cloud-state/objects/upload-start",
        params.token,
        {
          method: "POST",
          json: {
            objectId: params.objectId,
            scopeId: params.scopeId,
            tier: "brain",
            epoch: 1,
            sizeBytes: envelope.byteLength,
            ...(params.expectedVersion !== undefined
              ? { expectedVersion: params.expectedVersion }
              : {}),
          },
          ...(params.ifMatch
            ? { headers: { "if-match": params.ifMatch } }
            : {}),
        },
      );
      return { startRes, envelope, contentHmac, wrappedDek };
    }

    async function putToR2(uploadUrl: string, envelope: Uint8Array) {
      const res = await mockR2.mockFetch(uploadUrl, {
        method: "PUT",
        headers: { "content-type": "application/octet-stream" },
        body: envelope,
      });
      expect(res.status).toBe(200);
    }

    async function decryptFromUrl<T>(params: {
      downloadUrl: string;
      wrappedDek: string;
      objectId: string;
      scopeId: string;
      epoch: number;
      contentHmac: string;
    }): Promise<T> {
      const raw = new Uint8Array(
        await (await mockR2.mockFetch(params.downloadUrl)).arrayBuffer(),
      );
      const dek = await unwrapObjectDek(params.wrappedDek, scopeEpochKey, {
        objectId: params.objectId,
        scopeId: params.scopeId,
        epoch: params.epoch,
      });
      const plain = await openChunkedEnvelope({
        objectDek: dek,
        scopeId: params.scopeId,
        objectId: params.objectId,
        envelope: raw,
        expectedHmac: params.contentHmac,
      });
      return JSON.parse(new TextDecoder().decode(plain)) as T;
    }

    // 1. Missing object conflict: expectedVersion >= 1 on absent object returns 409 with currentVersion: 0.
    const objectId = randomUUID();
    const missingStart = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { host: "A", items: ["v1"] },
      expectedVersion: 1,
    });
    expect(missingStart.startRes.status).toBe(409);
    const missingStartErr = await body(
      missingStart.startRes,
      "CloudStateObjectConflictError",
    );
    expect(missingStartErr.conflict?.currentVersion).toBe(0);
    expect(missingStartErr.conflict?.expectedVersion).toBe(1);
    expect(missingStartErr.conflict?.object).toBeNull();
    expect(missingStartErr.conflict?.downloadUrl).toBeNull();

    // Also test missing-object conflict directly on upload-commit (when upload-start omitted expectedVersion).
    const preCreate = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { host: "A", items: ["v1"] },
    });
    expect(preCreate.startRes.status).toBe(201);
    const preCreateTicket = await body(
      preCreate.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(preCreateTicket.uploadUrl, preCreate.envelope);

    const missingCommit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: preCreateTicket.uploadId,
          wrappedDek: preCreate.wrappedDek,
          contentHmac: preCreate.contentHmac,
          expectedVersion: 1,
        },
      },
    );
    expect(missingCommit.status).toBe(409);
    const missingCommitErr = await body(
      missingCommit,
      "CloudStateObjectConflictError",
    );
    expect(missingCommitErr.conflict?.currentVersion).toBe(0);
    expect(missingCommitErr.conflict?.object).toBeNull();

    // 2. Initial create with expectedVersion: 0 succeeds -> version 1 and ETag "1".
    const v1Commit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: preCreateTicket.uploadId,
          wrappedDek: preCreate.wrappedDek,
          contentHmac: preCreate.contentHmac,
          expectedVersion: 0,
        },
      },
    );
    expect(v1Commit.status).toBe(200);
    expect(v1Commit.headers.get("etag")).toBe('"1"');
    const v1Meta = await body(v1Commit, "CloudStateObjectMeta");
    expect(v1Meta.version).toBe(1);

    // GET returns version 1 and ETag "1".
    const getV1 = await bearerReq(
      `/v1/cloud-state/objects/${objectId}`,
      aliceToken,
    );
    expect(getV1.status).toBe(200);
    expect(getV1.headers.get("etag")).toBe('"1"');
    expect((await body(getV1, "CloudStateObjectGet")).object.version).toBe(1);

    // 3. Create conflict: expectedVersion: 0 when object already exists at version 1 -> 409 with authoritative blob.
    const dupCreateStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { host: "B", items: ["dup"] },
    });
    const dupCreateTicket = await body(
      dupCreateStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(dupCreateTicket.uploadUrl, dupCreateStage.envelope);
    const dupCreateCommit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: dupCreateTicket.uploadId,
          wrappedDek: dupCreateStage.wrappedDek,
          contentHmac: dupCreateStage.contentHmac,
          expectedVersion: 0,
        },
      },
    );
    expect(dupCreateCommit.status).toBe(409);
    expect(dupCreateCommit.headers.get("etag")).toBe('"1"');
    const dupErr = await body(dupCreateCommit, "CloudStateObjectConflictError");
    expect(dupErr.conflict?.expectedVersion).toBe(0);
    expect(dupErr.conflict?.currentVersion).toBe(1);
    expect(dupErr.conflict?.object?.contentHmac).toBe(v1Meta.contentHmac);
    expect(dupErr.conflict?.downloadUrl).not.toBeNull();

    // 4. Normal monotonic increment: 1 -> 2 (body expectedVersion) and 2 -> 3 (If-Match header).
    const v2Stage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { host: "A", items: ["v1", "v2"] },
      expectedVersion: 1,
    });
    expect(v2Stage.startRes.status).toBe(201);
    const v2Ticket = await body(
      v2Stage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(v2Ticket.uploadUrl, v2Stage.envelope);
    const v2Commit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: v2Ticket.uploadId,
          wrappedDek: v2Stage.wrappedDek,
          contentHmac: v2Stage.contentHmac,
          expectedVersion: 1,
        },
      },
    );
    expect(v2Commit.status).toBe(200);
    expect(v2Commit.headers.get("etag")).toBe('"2"');
    const v2Meta = await body(v2Commit, "CloudStateObjectMeta");
    expect(v2Meta.version).toBe(2);

    // 5. Stale write (expectedVersion: 1 when server is at 2) -> 409 with authoritative v2 state + full merge & retry -> v3.
    const staleStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { host: "B", items: ["v1", "b_edit"] },
    });
    const staleTicket = await body(
      staleStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(staleTicket.uploadUrl, staleStage.envelope);

    // Malformed (including unquoted weak W/1) or conflicting If-Match header returns 400.
    const badHeader = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        headers: { "if-match": "*" },
        json: {
          uploadId: staleTicket.uploadId,
          wrappedDek: staleStage.wrappedDek,
          contentHmac: staleStage.contentHmac,
        },
      },
    );
    expect(badHeader.status).toBe(400);

    const badWeakHeader = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        headers: { "if-match": "W/1" },
        json: {
          uploadId: staleTicket.uploadId,
          wrappedDek: staleStage.wrappedDek,
          contentHmac: staleStage.contentHmac,
        },
      },
    );
    expect(badWeakHeader.status).toBe(400);

    const mismatchedHeader = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        headers: { "if-match": '"2"' },
        json: {
          uploadId: staleTicket.uploadId,
          wrappedDek: staleStage.wrappedDek,
          contentHmac: staleStage.contentHmac,
          expectedVersion: 1,
        },
      },
    );
    expect(mismatchedHeader.status).toBe(400);

    const staleCommit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: staleTicket.uploadId,
          wrappedDek: staleStage.wrappedDek,
          contentHmac: staleStage.contentHmac,
          expectedVersion: 1,
        },
      },
    );
    expect(staleCommit.status).toBe(409);
    expect(staleCommit.headers.get("etag")).toBe('"2"');
    const staleErr = await body(staleCommit, "CloudStateObjectConflictError");
    expect(staleErr.conflict?.expectedVersion).toBe(1);
    expect(staleErr.conflict?.currentVersion).toBe(2);
    expect(staleErr.conflict?.object?.version).toBe(2);
    expect(staleErr.conflict?.object?.contentHmac).toBe(v2Meta.contentHmac);
    expect(staleErr.conflict?.downloadUrl).not.toBeNull();

    // Losing host immediately downloads authoritative v2 blob from 409 payload, decrypts, merges, re-encrypts, and retries via If-Match.
    if (!staleErr.conflict?.object || !staleErr.conflict.downloadUrl) {
      throw new Error("expected authoritative object and downloadUrl in 409");
    }
    const serverV2Plain = await decryptFromUrl<{
      host: string;
      items: string[];
    }>({
      downloadUrl: staleErr.conflict.downloadUrl,
      wrappedDek: staleErr.conflict.object.wrappedDek,
      objectId,
      scopeId,
      epoch: staleErr.conflict.object.epoch,
      contentHmac: staleErr.conflict.object.contentHmac,
    });
    expect(serverV2Plain).toEqual({ host: "A", items: ["v1", "v2"] });

    const mergedStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: {
        host: "B",
        items: [...serverV2Plain.items, "b_edit"],
      },
      ifMatch: '"2"',
    });
    expect(mergedStage.startRes.status).toBe(201);
    const mergedTicket = await body(
      mergedStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(mergedTicket.uploadUrl, mergedStage.envelope);
    const v3Commit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        headers: { "if-match": 'W/"2"' },
        json: {
          uploadId: mergedTicket.uploadId,
          wrappedDek: mergedStage.wrappedDek,
          contentHmac: mergedStage.contentHmac,
        },
      },
    );
    expect(v3Commit.status).toBe(200);
    expect(v3Commit.headers.get("etag")).toBe('"3"');
    const v3Meta = await body(v3Commit, "CloudStateObjectMeta");
    expect(v3Meta.version).toBe(3);

    // 6. Cross-user / cross-scope tampering guard: Bob gets 403 (never 409 version leak) targeting Alice's objectId.
    const bobProbeStart = await stageEncryptedObject({
      token: bobToken,
      scopeId: bobScopeId,
      objectId,
      payload: { attacker: true },
      expectedVersion: 1,
    });
    expect(bobProbeStart.startRes.status).toBe(403);

    // 7. Concurrent Promise.all create race (expectedVersion: 0): strictly one 200 and one 409 with zero 500.
    const raceCreateId = randomUUID();
    const [raceCreateA, raceCreateB] = await Promise.all([
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { winner: "host-A" },
      }),
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { winner: "host-B" },
      }),
    ]);
    const ticketCreateA = await body(
      raceCreateA.startRes,
      "CloudStateObjectUploadTicket",
    );
    const ticketCreateB = await body(
      raceCreateB.startRes,
      "CloudStateObjectUploadTicket",
    );
    await Promise.all([
      putToR2(ticketCreateA.uploadUrl, raceCreateA.envelope),
      putToR2(ticketCreateB.uploadUrl, raceCreateB.envelope),
    ]);

    const [createResA, createResB] = await Promise.all([
      bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: ticketCreateA.uploadId,
            wrappedDek: raceCreateA.wrappedDek,
            contentHmac: raceCreateA.contentHmac,
            expectedVersion: 0,
          },
        },
      ),
      bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: ticketCreateB.uploadId,
            wrappedDek: raceCreateB.wrappedDek,
            contentHmac: raceCreateB.contentHmac,
            expectedVersion: 0,
          },
        },
      ),
    ]);
    expect([createResA.status, createResB.status].sort()).toEqual([200, 409]);
    const createWinnerRes = createResA.status === 200 ? createResA : createResB;
    const createLoserRes = createResA.status === 409 ? createResA : createResB;
    const createWinnerMeta = await body(
      createWinnerRes,
      "CloudStateObjectMeta",
    );
    const createLoserErr = await body(
      createLoserRes,
      "CloudStateObjectConflictError",
    );
    expect(createWinnerMeta.version).toBe(1);
    expect(createLoserErr.conflict?.currentVersion).toBe(1);
    expect(createLoserErr.conflict?.object?.contentHmac).toBe(
      createWinnerMeta.contentHmac,
    );

    // 8. Concurrent Promise.all update race (same expectedVersion: 1): strictly one 200 (v2) and one 409 (currentVersion: 2).
    const [raceUpdA, raceUpdB] = await Promise.all([
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { winner: "update-A" },
      }),
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { winner: "update-B" },
      }),
    ]);
    const ticketUpdA = await body(
      raceUpdA.startRes,
      "CloudStateObjectUploadTicket",
    );
    const ticketUpdB = await body(
      raceUpdB.startRes,
      "CloudStateObjectUploadTicket",
    );
    await Promise.all([
      putToR2(ticketUpdA.uploadUrl, raceUpdA.envelope),
      putToR2(ticketUpdB.uploadUrl, raceUpdB.envelope),
    ]);

    const [updResA, updResB] = await Promise.all([
      bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: ticketUpdA.uploadId,
            wrappedDek: raceUpdA.wrappedDek,
            contentHmac: raceUpdA.contentHmac,
            expectedVersion: 1,
          },
        },
      ),
      bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: ticketUpdB.uploadId,
            wrappedDek: raceUpdB.wrappedDek,
            contentHmac: raceUpdB.contentHmac,
            expectedVersion: 1,
          },
        },
      ),
    ]);
    expect([updResA.status, updResB.status].sort()).toEqual([200, 409]);
    const updWinnerRes = updResA.status === 200 ? updResA : updResB;
    const updLoserRes = updResA.status === 409 ? updResA : updResB;
    const updWinnerMeta = await body(updWinnerRes, "CloudStateObjectMeta");
    const updLoserErr = await body(
      updLoserRes,
      "CloudStateObjectConflictError",
    );
    expect(updWinnerMeta.version).toBe(2);
    expect(updLoserErr.conflict?.currentVersion).toBe(2);
    expect(updLoserErr.conflict?.object?.contentHmac).toBe(
      updWinnerMeta.contentHmac,
    );
    if (!updLoserErr.conflict?.object || !updLoserErr.conflict.downloadUrl) {
      throw new Error("expected winner blob downloadUrl in 409");
    }
    const winnerPayload = await decryptFromUrl<{ winner: string }>({
      downloadUrl: updLoserErr.conflict.downloadUrl,
      wrappedDek: updLoserErr.conflict.object.wrappedDek,
      objectId: raceCreateId,
      scopeId,
      epoch: 1,
      contentHmac: updLoserErr.conflict.object.contentHmac,
    });
    expect(["update-A", "update-B"]).toContain(winnerPayload.winner);

    // 9. Compaction CAS: stale expectedVersion fails with 409; concurrent compact vs upload-commit yields strictly one 200 and one 409.
    await bearerReq(
      `/v1/cloud-state/objects/${raceCreateId}/deltas`,
      aliceToken,
      {
        method: "POST",
        json: {
          epoch: 1,
          sealedDelta: randomBytes(32).toString("base64url"),
        },
      },
    );
    const [compactStage, commitStage] = await Promise.all([
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { kind: "compacted" },
      }),
      stageEncryptedObject({
        token: aliceToken,
        scopeId,
        objectId: raceCreateId,
        payload: { kind: "commit" },
      }),
    ]);
    const compactTicket = await body(
      compactStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    const commitTicket = await body(
      commitStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await Promise.all([
      putToR2(compactTicket.uploadUrl, compactStage.envelope),
      putToR2(commitTicket.uploadUrl, commitStage.envelope),
    ]);

    // Stale compact (expectedVersion: 1 when at version 2) returns 409 with uncompactedDeltaCount: 1.
    const staleCompact = await bearerReq(
      `/v1/cloud-state/objects/${raceCreateId}/compact`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: compactTicket.uploadId,
          epoch: 1,
          wrappedDek: compactStage.wrappedDek,
          contentHmac: compactStage.contentHmac,
          upToSeq: 1,
          expectedVersion: 1,
        },
      },
    );
    expect(staleCompact.status).toBe(409);
    const staleCompactErr = await body(
      staleCompact,
      "CloudStateObjectConflictError",
    );
    expect(staleCompactErr.conflict?.currentVersion).toBe(2);
    expect(staleCompactErr.conflict?.uncompactedDeltaCount).toBe(1);

    // Concurrent compact vs upload-commit at expectedVersion: 2 -> strictly one 200 (v3) and one 409.
    const [compactRaceRes, commitRaceRes] = await Promise.all([
      bearerReq(`/v1/cloud-state/objects/${raceCreateId}/compact`, aliceToken, {
        method: "POST",
        json: {
          uploadId: compactTicket.uploadId,
          epoch: 1,
          wrappedDek: compactStage.wrappedDek,
          contentHmac: compactStage.contentHmac,
          upToSeq: 1,
          expectedVersion: 2,
        },
      }),
      bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: commitTicket.uploadId,
            wrappedDek: commitStage.wrappedDek,
            contentHmac: commitStage.contentHmac,
            expectedVersion: 2,
          },
        },
      ),
    ]);
    expect([compactRaceRes.status, commitRaceRes.status].sort()).toEqual([
      200, 409,
    ]);

    // 10. Backwards-compatible legacy writes (omitting expectedVersion & If-Match) still succeed and increment version monotonically.
    const legacyStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId: raceCreateId,
      payload: { legacy: true },
    });
    const legacyTicket = await body(
      legacyStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(legacyTicket.uploadUrl, legacyStage.envelope);
    const legacyCommit = await bearerReq(
      `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: legacyTicket.uploadId,
          wrappedDek: legacyStage.wrappedDek,
          contentHmac: legacyStage.contentHmac,
        },
      },
    );
    expect(legacyCommit.status).toBe(200);
    const legacyMeta = await body(legacyCommit, "CloudStateObjectMeta");
    expect(legacyMeta.version).toBe(4);

    // 11. DELETE If-Match guard rejects stale version with 409 and succeeds on matching version.
    const staleDel = await bearerReq(
      `/v1/cloud-state/objects/${raceCreateId}`,
      aliceToken,
      {
        method: "DELETE",
        headers: { "if-match": '"3"' },
      },
    );
    expect(staleDel.status).toBe(409);
    expect(
      (await body(staleDel, "CloudStateObjectConflictError")).conflict
        ?.currentVersion,
    ).toBe(4);

    const matchingDel = await bearerReq(
      `/v1/cloud-state/objects/${raceCreateId}`,
      aliceToken,
      {
        method: "DELETE",
        headers: { "if-match": '"4"' },
      },
    );
    expect(matchingDel.status).toBe(200);

    // 11b. Crypto-shredded object CAS returns 409 matching CloudStateObjectConflictError with conflict omitted (terminal).
    const shreddedStart = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId: raceCreateId,
      payload: { shredded: true },
      expectedVersion: 0,
    });
    expect(shreddedStart.startRes.status).toBe(409);
    const shreddedStartErr = await body(
      shreddedStart.startRes,
      "CloudStateObjectConflictError",
    );
    expect(shreddedStartErr.error.code).toBe("conflict");
    expect(shreddedStartErr.conflict).toBeUndefined();

    // Also test upload-commit against a crypto-shredded object when a concurrent ticket still exists.
    const orphanUploadId = randomUUID();
    const orphanR2Key = `cloud-state/shredded/${raceCreateId}/${orphanUploadId}`;
    const orphanDek = randomBytes(32);
    const { envelope: orphanEnvelope, contentHmac: orphanHmac } =
      await sealChunkedEnvelope({
        objectDek: orphanDek,
        scopeId,
        objectId: raceCreateId,
        blobId: `blob_${randomUUID().slice(0, 8)}`,
        plaintext: new TextEncoder().encode(
          JSON.stringify({ shreddedCommit: true }),
        ),
      });
    const orphanWrappedDek = await wrapObjectDek(orphanDek, scopeEpochKey, {
      objectId: raceCreateId,
      scopeId,
      epoch: 1,
    });
    mockR2.bucket.set(orphanR2Key, orphanEnvelope);
    await database.db
      .insertInto("cloud_state_uploads")
      .values({
        upload_id: orphanUploadId,
        object_id: raceCreateId,
        scope_id: scopeId,
        owner_user_id: ALICE,
        tier: "brain",
        epoch: 1,
        r2_key: orphanR2Key,
        declared_size_bytes: orphanEnvelope.byteLength,
        expires_at: new Date(Date.now() + 60_000),
      })
      .execute();

    for (const expectedVersion of [0, 4]) {
      const shreddedCommit = await bearerReq(
        `/v1/cloud-state/objects/${raceCreateId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: orphanUploadId,
            wrappedDek: orphanWrappedDek,
            contentHmac: orphanHmac,
            expectedVersion,
          },
        },
      );
      expect(shreddedCommit.status).toBe(409);
      const shreddedCommitErr = await body(
        shreddedCommit,
        "CloudStateObjectConflictError",
      );
      expect(shreddedCommitErr.error.code).toBe("conflict");
      expect(shreddedCommitErr.conflict).toBeUndefined();
    }

    // 11c. CORS preflight allows If-Match header for cross-origin web sessions.
    const corsPreflight = await app.request(
      `/v1/cloud-state/objects/${objectId}`,
      {
        method: "OPTIONS",
        headers: {
          origin: APP_ORIGIN,
          "access-control-request-method": "DELETE",
          "access-control-request-headers":
            "authorization,content-type,if-match",
        },
      },
    );
    expect(corsPreflight.status).toBe(204);
    const allowedHeaders = (
      corsPreflight.headers.get("access-control-allow-headers") ?? ""
    )
      .toLowerCase()
      .split(",")
      .map((h) => h.trim());
    expect(allowedHeaders).toContain("if-match");

    // 11d. Atomic upload ticket consumption: duplicate concurrent commit/compact and expired tickets fail with 404 without mutating state.
    const replayStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { step: "single-consume" },
    });
    const replayTicket = await body(
      replayStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(replayTicket.uploadUrl, replayStage.envelope);

    const [dupCommitA, dupCommitB] = await Promise.all([
      bearerReq(
        `/v1/cloud-state/objects/${objectId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: replayTicket.uploadId,
            wrappedDek: replayStage.wrappedDek,
            contentHmac: replayStage.contentHmac,
          },
        },
      ),
      bearerReq(
        `/v1/cloud-state/objects/${objectId}/upload-commit`,
        aliceToken,
        {
          method: "POST",
          json: {
            uploadId: replayTicket.uploadId,
            wrappedDek: replayStage.wrappedDek,
            contentHmac: replayStage.contentHmac,
          },
        },
      ),
    ]);
    expect([dupCommitA.status, dupCommitB.status].sort()).toEqual([200, 404]);
    const afterSingleConsume = await database.db
      .selectFrom("cloud_state_objects")
      .select(["version", "r2_key"])
      .where("object_id", "=", objectId)
      .executeTakeFirstOrThrow();
    expect(afterSingleConsume.version).toBe(4);
    expect(afterSingleConsume.r2_key).toBe(replayTicket.r2Key);

    // Concurrent duplicate compact sharing one uploadId: strictly one 200 and one 404, version increments once.
    const compactDupStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { step: "single-compact" },
    });
    const compactDupTicket = await body(
      compactDupStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(compactDupTicket.uploadUrl, compactDupStage.envelope);

    const [dupCompactA, dupCompactB] = await Promise.all([
      bearerReq(`/v1/cloud-state/objects/${objectId}/compact`, aliceToken, {
        method: "POST",
        json: {
          uploadId: compactDupTicket.uploadId,
          epoch: 1,
          wrappedDek: compactDupStage.wrappedDek,
          contentHmac: compactDupStage.contentHmac,
          upToSeq: 0,
        },
      }),
      bearerReq(`/v1/cloud-state/objects/${objectId}/compact`, aliceToken, {
        method: "POST",
        json: {
          uploadId: compactDupTicket.uploadId,
          epoch: 1,
          wrappedDek: compactDupStage.wrappedDek,
          contentHmac: compactDupStage.contentHmac,
          upToSeq: 0,
        },
      }),
    ]);
    expect([dupCompactA.status, dupCompactB.status].sort()).toEqual([200, 404]);
    const afterSingleCompact = await database.db
      .selectFrom("cloud_state_objects")
      .select(["version", "r2_key"])
      .where("object_id", "=", objectId)
      .executeTakeFirstOrThrow();
    expect(afterSingleCompact.version).toBe(5);
    expect(afterSingleCompact.r2_key).toBe(compactDupTicket.r2Key);

    // Expired ticket swept before commit/compact returns 404 and leaves object version & r2_key untouched.
    const expiredStage = await stageEncryptedObject({
      token: aliceToken,
      scopeId,
      objectId,
      payload: { step: "expired" },
    });
    const expiredTicket = await body(
      expiredStage.startRes,
      "CloudStateObjectUploadTicket",
    );
    await putToR2(expiredTicket.uploadUrl, expiredStage.envelope);
    await database.db
      .updateTable("cloud_state_uploads")
      .set({ expires_at: new Date(Date.now() - 5_000) })
      .where("upload_id", "=", expiredTicket.uploadId)
      .execute();
    await sweepCloudState(database.db, mockR2.r2, log);

    const expiredCommit = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/upload-commit`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: expiredTicket.uploadId,
          wrappedDek: expiredStage.wrappedDek,
          contentHmac: expiredStage.contentHmac,
          expectedVersion: 5,
        },
      },
    );
    expect(expiredCommit.status).toBe(404);

    const expiredCompact = await bearerReq(
      `/v1/cloud-state/objects/${objectId}/compact`,
      aliceToken,
      {
        method: "POST",
        json: {
          uploadId: expiredTicket.uploadId,
          epoch: 1,
          wrappedDek: expiredStage.wrappedDek,
          contentHmac: expiredStage.contentHmac,
          upToSeq: 0,
          expectedVersion: 5,
        },
      },
    );
    expect(expiredCompact.status).toBe(404);

    const unchangedAfterExpired = await database.db
      .selectFrom("cloud_state_objects")
      .select(["version", "r2_key"])
      .where("object_id", "=", objectId)
      .executeTakeFirstOrThrow();
    expect(unchangedAfterExpired.version).toBe(5);
    expect(unchangedAfterExpired.r2_key).toBe(compactDupTicket.r2Key);

    // 12. Concurrent Promise.all keybag & identity-key creates with expectedVersion: 0 -> strictly one 201 and one 409 (zero 500).
    const ark = randomBytes(32);
    const fp = await arkFingerprintHex(ark);
    const makeKeybagBody = () => ({
      expectedVersion: 0,
      arkFingerprint: fp,
      slots: [
        {
          id: randomUUID(),
          slotType: "recovery" as const,
          slotRef: "rec_1",
          wrappedArk: randomBytes(60).toString("base64url"),
          kdfParams: { algorithm: "argon2id", memoryKib: 65536, iterations: 3 },
          aadContext: `sikemux-cloud-state|keybag-slot|v1|${ALICE}|recovery`,
        },
      ],
    });
    const [kbResA, kbResB] = await Promise.all([
      bearerReq("/v1/cloud-state/keybag", aliceToken, {
        method: "PUT",
        json: makeKeybagBody(),
      }),
      bearerReq("/v1/cloud-state/keybag", aliceToken, {
        method: "PUT",
        json: makeKeybagBody(),
      }),
    ]);
    expect([kbResA.status, kbResB.status].sort()).toEqual([201, 409]);

    const idBody = {
      expectedVersion: 0,
      ed25519Pub: `ed25519_race_${"a".repeat(32)}`,
      x25519Pub: `x25519_race_${"b".repeat(32)}`,
      pqPub: null,
      bindingSignature: `sig_race_${"c".repeat(64)}`,
    };
    const [idResA, idResB] = await Promise.all([
      bearerReq("/v1/cloud-state/identity-key", aliceToken, {
        method: "PUT",
        json: idBody,
      }),
      bearerReq("/v1/cloud-state/identity-key", aliceToken, {
        method: "PUT",
        json: idBody,
      }),
    ]);
    expect([idResA.status, idResB.status].sort()).toEqual([201, 409]);
  });
});
