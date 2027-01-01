import { Hono, type Context } from "hono";
import type {
  CloudStateObjectConflictError,
  CloudStateTier,
} from "@sikemux/protocol";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import { ApiFailure, limitBody, readBody } from "../http.ts";
import { perUser } from "../limits.ts";
import {
  CloudStateObjectConflictFailure,
  appendObjectDelta,
  compactObjectDeltas,
  deleteObjectCryptoShred,
  getCloudStateObject,
  getCloudStateQuota,
  listObjectDeltas,
  listScopeObjects,
  resolveExpectedVersion,
  startObjectUpload,
  commitObjectUpload,
} from "./objects.ts";
import {
  addKeySlot,
  createScopeEpoch,
  getKeybag,
  getLatestScopeEpoch,
  getScopeEpoch,
  getScopeTransparencyLog,
  getUserIdentityKey,
  listScopeMembers,
  putKeybag,
  putScopeEpochWraps,
  putUserIdentityKey,
  revokeKeySlot,
  revokeScopeMember,
} from "./store.ts";

const CLOUD_STATE_BODY_LIMIT = 512 * 1024;
const TIERS = new Set<CloudStateTier>(["brain", "archive", "media"]);

function actorOf(identity: { userId: string; deviceKey?: string }): string {
  return identity.deviceKey
    ? `device:${identity.deviceKey}`
    : `user:${identity.userId}`;
}

function parsePositiveEpoch(raw: string): number {
  if (!/^[1-9][0-9]{0,9}$/.test(raw)) {
    throw new ApiFailure(
      400,
      "bad_request",
      "Epoch must be a positive integer.",
    );
  }
  const value = Number(raw);
  if (!Number.isSafeInteger(value) || value > 2_147_483_647) {
    throw new ApiFailure(400, "bad_request", "Epoch out of range.");
  }
  return value;
}

function objectConflictResponse(
  c: Context<AuthEnv>,
  error: CloudStateObjectConflictFailure,
) {
  if (error.conflict.object !== null) {
    c.header("ETag", `"${error.conflict.currentVersion}"`);
  }
  const payload: CloudStateObjectConflictError = {
    error: {
      code: "conflict",
      message: error.message,
      requestId: c.get("requestId"),
    },
    conflict: error.conflict,
  };
  return c.json(payload, 409);
}

export function cloudStateRoutes(services: Services) {
  const { database, verifier, limiter, stash, extension, log } = services;
  const r2 = stash?.r2 ?? null;
  const app = new Hono<AuthEnv>();

  // Cloud State accepts hosts, phones/devices, and web sessions (Passkey PRF) so
  // clients can decrypt durable state even when every host is asleep.
  // Vault (/v1/vault/*) remains strictly host-only in vault/routes.ts.
  app.use("*", limitBody<AuthEnv>(CLOUD_STATE_BODY_LIMIT));
  app.use(
    "*",
    requireIdentity(verifier, database.db, {
      accept: ["host", "device", "session"],
    }),
  );
  app.use("*", perUser(limiter, "cloud-state", 300));

  // --- Account Keybag & Slots ---

  app.get("/keybag", async (c) => {
    const identity = c.get("identity");
    const keybag = await getKeybag(database.db, identity.userId);
    if (!keybag) {
      throw new ApiFailure(404, "not_found", "Account keybag not found.");
    }
    c.header("ETag", `"${keybag.version}"`);
    return c.json(keybag);
  });

  app.put("/keybag", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "AccountKeybagPut");
    const expectedVersion = resolveExpectedVersion(
      body.expectedVersion,
      c.req.header("if-match"),
    );
    const { keybag, created } = await putKeybag(
      database.db,
      identity.userId,
      actorOf(identity),
      body,
      expectedVersion,
    );
    c.header("ETag", `"${keybag.version}"`);
    return c.json(keybag, created ? 201 : 200);
  });

  app.post("/keybag/slots", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "AccountKeySlotInput");
    const slot = await addKeySlot(
      database.db,
      identity.userId,
      actorOf(identity),
      body,
    );
    return c.json(slot, 201);
  });

  app.delete("/keybag/slots/:slotId", async (c) => {
    const identity = c.get("identity");
    await revokeKeySlot(
      database.db,
      identity.userId,
      actorOf(identity),
      c.req.param("slotId"),
    );
    return c.body(null, 204);
  });

  // --- User Identity Keys ---

  app.put("/identity-key", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "UserIdentityKeyPut");
    const expectedVersion = resolveExpectedVersion(
      body.expectedVersion,
      c.req.header("if-match"),
    );
    const { key, created } = await putUserIdentityKey(
      database.db,
      identity.userId,
      body,
      expectedVersion,
    );
    c.header("ETag", `"${key.keyVersion}"`);
    return c.json(key, created ? 201 : 200);
  });

  app.get("/identity-keys/:userId", async (c) => {
    const key = await getUserIdentityKey(database.db, c.req.param("userId"));
    if (!key) {
      throw new ApiFailure(404, "not_found", "User identity key not found.");
    }
    c.header("ETag", `"${key.keyVersion}"`);
    return c.json(key);
  });

  // --- Generic Scope Epochs, Wraps, Revocation & Transparency Log ---

  app.post("/scopes/:scopeId/epochs", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "ScopeEpochCreate");
    const epoch = await createScopeEpoch(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      actorOf(identity),
      body,
      extension,
    );
    return c.json(epoch, 201);
  });

  app.get("/scopes/:scopeId/epochs", async (c) => {
    const identity = c.get("identity");
    const epoch = await getLatestScopeEpoch(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      extension,
    );
    return c.json(epoch);
  });

  app.get("/scopes/:scopeId/epochs/:epoch", async (c) => {
    const identity = c.get("identity");
    const epoch = await getScopeEpoch(
      database.db,
      c.req.param("scopeId"),
      parsePositiveEpoch(c.req.param("epoch")),
      identity.userId,
      extension,
    );
    return c.json(epoch);
  });

  app.put("/scopes/:scopeId/epochs/:epoch/wraps", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "ScopeEpochWrapsPut");
    const epoch = await putScopeEpochWraps(
      database.db,
      c.req.param("scopeId"),
      parsePositiveEpoch(c.req.param("epoch")),
      identity.userId,
      actorOf(identity),
      body,
      extension,
    );
    return c.json(epoch);
  });

  app.post("/scopes/:scopeId/revoke", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "ScopeMemberRevoke");
    const result = await revokeScopeMember(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      body,
      extension,
    );
    return c.json(result);
  });

  app.get("/scopes/:scopeId/members", async (c) => {
    const identity = c.get("identity");
    const result = await listScopeMembers(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      extension,
    );
    return c.json(result);
  });

  app.get("/scopes/:scopeId/transparency-log", async (c) => {
    const identity = c.get("identity");
    const afterId = c.req.query("afterId");
    const result = await getScopeTransparencyLog(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      afterId,
      extension,
    );
    return c.json(result);
  });

  // --- Quota & PII-Free Cloud State Objects + Hot Delta Buffer ---

  app.get("/quota", async (c) => {
    const identity = c.get("identity");
    const quota = await getCloudStateQuota(
      database.db,
      identity.userId,
      extension,
    );
    return c.json(quota);
  });

  app.post("/objects/upload-start", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "CloudStateObjectUploadStart");
    try {
      const ticket = await startObjectUpload(
        database.db,
        r2,
        identity.userId,
        body,
        extension,
        c.req.header("if-match"),
      );
      return c.json(ticket, 201);
    } catch (error) {
      if (error instanceof CloudStateObjectConflictFailure) {
        return objectConflictResponse(c, error);
      }
      throw error;
    }
  });

  app.post("/objects/:objectId/upload-commit", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "CloudStateObjectUploadCommit");
    try {
      const meta = await commitObjectUpload(
        database.db,
        r2,
        identity.userId,
        c.req.param("objectId"),
        body,
        extension,
        log,
        c.req.header("if-match"),
      );
      c.header("ETag", `"${meta.version}"`);
      return c.json(meta);
    } catch (error) {
      if (error instanceof CloudStateObjectConflictFailure) {
        return objectConflictResponse(c, error);
      }
      throw error;
    }
  });

  app.get("/scopes/:scopeId/objects", async (c) => {
    const identity = c.get("identity");
    const rawTier = c.req.query("tier");
    let tier: CloudStateTier | undefined;
    if (rawTier !== undefined) {
      if (!TIERS.has(rawTier as CloudStateTier)) {
        throw new ApiFailure(400, "bad_request", "Invalid tier filter.");
      }
      tier = rawTier as CloudStateTier;
    }
    const list = await listScopeObjects(
      database.db,
      c.req.param("scopeId"),
      identity.userId,
      tier,
      extension,
    );
    return c.json(list);
  });

  app.get("/objects/:objectId", async (c) => {
    const identity = c.get("identity");
    const obj = await getCloudStateObject(
      database.db,
      r2,
      c.req.param("objectId"),
      identity.userId,
      extension,
    );
    c.header("ETag", `"${obj.object.version}"`);
    return c.json(obj);
  });

  app.delete("/objects/:objectId", async (c) => {
    const identity = c.get("identity");
    try {
      const result = await deleteObjectCryptoShred(
        database.db,
        r2,
        c.req.param("objectId"),
        identity.userId,
        log,
        extension,
        c.req.header("if-match"),
      );
      return c.json(result);
    } catch (error) {
      if (error instanceof CloudStateObjectConflictFailure) {
        return objectConflictResponse(c, error);
      }
      throw error;
    }
  });

  app.post("/objects/:objectId/deltas", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "CloudStateDeltaAppend");
    const delta = await appendObjectDelta(
      database.db,
      c.req.param("objectId"),
      identity.userId,
      body,
      extension,
    );
    return c.json(delta, 201);
  });

  app.get("/objects/:objectId/deltas", async (c) => {
    const identity = c.get("identity");
    const afterSeq = c.req.query("afterSeq");
    const list = await listObjectDeltas(
      database.db,
      c.req.param("objectId"),
      identity.userId,
      afterSeq,
      extension,
    );
    return c.json(list);
  });

  app.post("/objects/:objectId/compact", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "CloudStateCompactRequest");
    try {
      const result = await compactObjectDeltas(
        database.db,
        r2,
        c.req.param("objectId"),
        identity.userId,
        body,
        extension,
        log,
        c.req.header("if-match"),
      );
      c.header("ETag", `"${result.object.version}"`);
      return c.json(result);
    } catch (error) {
      if (error instanceof CloudStateObjectConflictFailure) {
        return objectConflictResponse(c, error);
      }
      throw error;
    }
  });

  return app;
}
