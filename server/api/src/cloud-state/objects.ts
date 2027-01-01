import { createHash, randomUUID } from "node:crypto";
import { sql, type Kysely, type Transaction } from "kysely";
import type {
  CloudStateCompactRequest,
  CloudStateCompactResult,
  CloudStateDelta,
  CloudStateDeltaAppend,
  CloudStateDeltaList,
  CloudStateObjectConflictDetail,
  CloudStateObjectDeleteResult,
  CloudStateObjectGet,
  CloudStateObjectList,
  CloudStateObjectMeta,
  CloudStateObjectUploadCommit,
  CloudStateObjectUploadStart,
  CloudStateObjectUploadTicket,
  CloudStateQuota,
  CloudStateTier,
  PlanId,
} from "@sikemux/protocol";

import type { Tables } from "../db.ts";
import type { ServerExtension } from "../extension.ts";
import { ApiFailure } from "../http.ts";
import type { Logger } from "../log.ts";
import type { R2Client } from "../storage/r2.ts";
import { assertScopeId, assertUuid, authorizeScopeAccess } from "./store.ts";

const CLOUD_STATE_PREFIX = "cloud-state/";
const UPLOAD_TICKET_SECONDS = 900;
const DOWNLOAD_PRESIGN_SECONDS = 300;
const MAX_BRAIN_OBJECT_BYTES = 256 * 1024 * 1024;
const MAX_TIER2_OBJECT_BYTES = 2 * 1024 * 1024 * 1024;
const MAX_UNCOMPACTED_DELTAS = 2_000;
const LIST_LIMIT = 500;
const DAY_MS = 24 * 60 * 60 * 1000;
const MAX_VERSION = 2_147_483_647;

export const TIER2_LIMIT_BYTES: Record<PlanId, number> = {
  free: 1 * 1024 * 1024 * 1024,
  team: 50 * 1024 * 1024 * 1024,
};

export const TIER2_DEFAULT_TTL_DAYS: Record<PlanId, number | null> = {
  free: 30,
  team: null,
};

type Db = Kysely<Tables> | Transaction<Tables>;

interface CloudStateObjectRow {
  object_id: string;
  scope_id: string;
  owner_user_id: string;
  tier: CloudStateTier;
  epoch: number;
  version: number;
  wrapped_dek: string | null;
  r2_key: string;
  size_bytes: string;
  content_hmac: string;
  ttl_expires_at: Date | null;
  deleted_at: Date | null;
  r2_deleted_at: Date | null;
  created_at: Date;
  updated_at: Date;
}

export class CloudStateObjectConflictFailure extends Error {
  readonly conflict: CloudStateObjectConflictDetail;

  constructor(message: string, conflict: CloudStateObjectConflictDetail) {
    super(message);
    this.conflict = conflict;
  }
}

export function parseIfMatchVersion(
  raw: string | undefined,
): number | undefined {
  if (raw === undefined) return undefined;
  let trimmed = raw.trim();
  if (!trimmed) {
    throw new ApiFailure(
      400,
      "bad_request",
      "Invalid If-Match version header.",
    );
  }
  if (trimmed.startsWith('W/"')) {
    trimmed = trimmed.slice(2);
  }
  if (trimmed.startsWith('"') || trimmed.endsWith('"')) {
    if (
      trimmed.length < 2 ||
      !trimmed.startsWith('"') ||
      !trimmed.endsWith('"')
    ) {
      throw new ApiFailure(
        400,
        "bad_request",
        "Invalid If-Match version header.",
      );
    }
    trimmed = trimmed.slice(1, -1);
  }
  if (!/^(0|[1-9][0-9]{0,9})$/.test(trimmed)) {
    throw new ApiFailure(
      400,
      "bad_request",
      "Invalid If-Match version header.",
    );
  }
  const value = Number(trimmed);
  if (!Number.isSafeInteger(value) || value > MAX_VERSION) {
    throw new ApiFailure(400, "bad_request", "If-Match version out of range.");
  }
  return value;
}

export function resolveExpectedVersion(
  bodyExpectedVersion: number | undefined,
  ifMatchHeader: string | undefined,
  options?: { min?: number },
): number | undefined {
  const headerVersion = parseIfMatchVersion(ifMatchHeader);
  if (
    bodyExpectedVersion !== undefined &&
    headerVersion !== undefined &&
    bodyExpectedVersion !== headerVersion
  ) {
    throw new ApiFailure(
      400,
      "bad_request",
      "expectedVersion in request body does not match If-Match header.",
    );
  }
  const resolved = bodyExpectedVersion ?? headerVersion;
  if (
    resolved !== undefined &&
    options?.min !== undefined &&
    resolved < options.min
  ) {
    throw new ApiFailure(
      400,
      "bad_request",
      `expectedVersion must be at least ${options.min}.`,
    );
  }
  return resolved;
}

export function cloudStateObjectR2Key(
  scopeId: string,
  objectId: string,
  uploadId: string,
): string {
  const scopeHash = createHash("sha256")
    .update(scopeId)
    .digest("hex")
    .slice(0, 16);
  return `${CLOUD_STATE_PREFIX}${scopeHash}/${objectId}/${uploadId}`;
}

function serializeObjectMeta(row: {
  object_id: string;
  scope_id: string;
  tier: CloudStateTier;
  epoch: number;
  version: number;
  wrapped_dek: string | null;
  r2_key: string;
  size_bytes: string;
  content_hmac: string;
  ttl_expires_at: Date | null;
  created_at: Date;
  updated_at: Date;
}): CloudStateObjectMeta {
  if (row.wrapped_dek === null) {
    throw new Error(`object ${row.object_id} is already crypto-shredded`);
  }
  return {
    objectId: row.object_id,
    scopeId: row.scope_id,
    tier: row.tier,
    epoch: row.epoch,
    version: row.version,
    wrappedDek: row.wrapped_dek,
    r2Key: row.r2_key,
    sizeBytes: Number(row.size_bytes),
    contentHmac: row.content_hmac,
    ttlExpiresAt: row.ttl_expires_at ? row.ttl_expires_at.toISOString() : null,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

async function buildObjectConflictFailure(
  db: Db,
  r2: R2Client | null,
  params: {
    objectId: string;
    scopeId: string;
    expectedVersion: number;
    row: CloudStateObjectRow | null;
  },
): Promise<CloudStateObjectConflictFailure> {
  const { objectId, scopeId, expectedVersion, row } = params;
  if (!row) {
    return new CloudStateObjectConflictFailure(
      `Cloud state object version conflict: expected version ${expectedVersion}, object does not exist (current version 0).`,
      {
        objectId,
        scopeId,
        expectedVersion,
        currentVersion: 0,
        object: null,
        downloadUrl: null,
        downloadExpiresAt: null,
        uncompactedDeltaCount: 0,
      },
    );
  }
  const countRow = await db
    .selectFrom("cloud_state_deltas")
    .select(sql<number>`count(*)::int`.as("count"))
    .where("object_id", "=", objectId)
    .where("compacted_at", "is", null)
    .executeTakeFirst();
  const downloadUrl = r2
    ? r2.presignGet(row.r2_key, {
        expiresSeconds: DOWNLOAD_PRESIGN_SECONDS,
        responseContentType: "application/octet-stream",
      })
    : null;
  const downloadExpiresAt = downloadUrl
    ? new Date(Date.now() + DOWNLOAD_PRESIGN_SECONDS * 1000).toISOString()
    : null;
  return new CloudStateObjectConflictFailure(
    `Cloud state object version conflict: expected version ${expectedVersion}, current version is ${row.version}.`,
    {
      objectId,
      scopeId: row.scope_id,
      expectedVersion,
      currentVersion: row.version,
      object: serializeObjectMeta(row),
      downloadUrl,
      downloadExpiresAt,
      uncompactedDeltaCount: countRow?.count ?? 0,
    },
  );
}

function serializeDelta(row: {
  seq: number;
  epoch: number;
  sealed_delta: string;
  size_bytes: number;
  created_at: Date;
}): CloudStateDelta {
  return {
    seq: row.seq,
    epoch: row.epoch,
    sealedDelta: row.sealed_delta,
    sizeBytes: row.size_bytes,
    createdAt: row.created_at.toISOString(),
  };
}

async function resolveAccountPlan(
  db: Kysely<Tables>,
  userId: string,
  extension?: ServerExtension,
): Promise<PlanId> {
  return (await extension?.accountPlan?.(db, userId)) ?? "free";
}

async function computeTierUsage(
  db: Db,
  userId: string,
): Promise<{ brainBytes: number; archiveBytes: number; mediaBytes: number }> {
  const now = new Date();
  const rows = await db
    .selectFrom("cloud_state_objects")
    .select([
      "tier",
      sql<string>`coalesce(sum(size_bytes), 0)::text`.as("total"),
    ])
    .where("owner_user_id", "=", userId)
    .where("deleted_at", "is", null)
    .where((eb) =>
      eb.or([eb("ttl_expires_at", "is", null), eb("ttl_expires_at", ">", now)]),
    )
    .groupBy("tier")
    .execute();

  let brainBytes = 0;
  let archiveBytes = 0;
  let mediaBytes = 0;
  for (const row of rows) {
    const value = Number(row.total);
    if (row.tier === "brain") brainBytes = value;
    else if (row.tier === "archive") archiveBytes = value;
    else if (row.tier === "media") mediaBytes = value;
  }
  return { brainBytes, archiveBytes, mediaBytes };
}

export async function getCloudStateQuota(
  db: Kysely<Tables>,
  userId: string,
  extension?: ServerExtension,
): Promise<CloudStateQuota> {
  const [plan, usage] = await Promise.all([
    resolveAccountPlan(db, userId, extension),
    computeTierUsage(db, userId),
  ]);
  const tier2UsedBytes = usage.archiveBytes + usage.mediaBytes;
  return {
    plan,
    brainUnlimited: true,
    brainBytes: usage.brainBytes,
    archiveBytes: usage.archiveBytes,
    mediaBytes: usage.mediaBytes,
    tier2UsedBytes,
    tier2LimitBytes: TIER2_LIMIT_BYTES[plan],
    tier2DefaultTtlDays: TIER2_DEFAULT_TTL_DAYS[plan],
  };
}

function enforceTierQuota(
  plan: PlanId,
  tier: CloudStateTier,
  tier2UsedBytes: number,
  sizeBytes: number,
  replacingBytes = 0,
): void {
  const maxObject =
    tier === "brain" ? MAX_BRAIN_OBJECT_BYTES : MAX_TIER2_OBJECT_BYTES;
  if (sizeBytes > maxObject) {
    throw new ApiFailure(
      413,
      "payload_too_large",
      `Object exceeds maximum size for tier ${tier}.`,
    );
  }
  if (tier === "brain") return;
  const projected = Math.max(0, tier2UsedBytes - replacingBytes) + sizeBytes;
  if (projected > TIER2_LIMIT_BYTES[plan]) {
    throw new ApiFailure(
      413,
      "payload_too_large",
      `Tier 2 (${tier}) quota exceeded for plan ${plan}.`,
    );
  }
}

function resolveTtlExpiresAt(
  plan: PlanId,
  tier: CloudStateTier,
  ttlSeconds?: number,
  noExpiry?: boolean,
): Date | null {
  if (tier === "brain" || noExpiry === true) {
    return null;
  }
  const defaultDays = TIER2_DEFAULT_TTL_DAYS[plan];
  const nowMs = Date.now();
  if (ttlSeconds !== undefined) {
    const requestedMs = ttlSeconds * 1000;
    if (defaultDays !== null) {
      const capMs = defaultDays * DAY_MS;
      return new Date(nowMs + Math.min(requestedMs, capMs));
    }
    return new Date(nowMs + requestedMs);
  }
  return defaultDays !== null ? new Date(nowMs + defaultDays * DAY_MS) : null;
}

function requireR2(r2: R2Client | null): R2Client {
  if (!r2) {
    throw new ApiFailure(
      503,
      "unavailable",
      "Object storage is not configured on this server.",
    );
  }
  return r2;
}

export async function startObjectUpload(
  db: Kysely<Tables>,
  r2: R2Client | null,
  userId: string,
  body: CloudStateObjectUploadStart,
  extension?: ServerExtension,
  ifMatchHeader?: string,
): Promise<CloudStateObjectUploadTicket> {
  const store = requireR2(r2);
  assertScopeId(body.scopeId);
  const expectedVersion = resolveExpectedVersion(
    body.expectedVersion,
    ifMatchHeader,
  );
  if (!body.objectId && expectedVersion !== undefined && expectedVersion > 0) {
    throw new ApiFailure(
      400,
      "bad_request",
      "expectedVersion > 0 requires an explicit objectId.",
    );
  }
  await authorizeScopeAccess(db, body.scopeId, userId, "write", extension);

  const epochRow = await db
    .selectFrom("scope_epochs")
    .select("epoch")
    .where("scope_id", "=", body.scopeId)
    .where("epoch", "=", body.epoch)
    .executeTakeFirst();
  if (!epochRow) {
    throw new ApiFailure(404, "not_found", "Scope epoch not found.");
  }

  const objectId = body.objectId
    ? assertUuid(body.objectId, "objectId")
    : randomUUID();
  let replacingBytes = 0;
  if (body.objectId) {
    const existing = await db
      .selectFrom("cloud_state_objects")
      .selectAll()
      .where("object_id", "=", objectId)
      .executeTakeFirst();
    if (existing) {
      if (existing.scope_id !== body.scopeId) {
        throw new ApiFailure(
          403,
          "forbidden",
          "objectId belongs to a different scope.",
        );
      }
      if (existing.deleted_at !== null) {
        throw new ApiFailure(
          409,
          "conflict",
          "Cannot reuse a crypto-shredded objectId.",
        );
      }
      if (
        expectedVersion !== undefined &&
        existing.version !== expectedVersion
      ) {
        throw await buildObjectConflictFailure(db, store, {
          objectId,
          scopeId: body.scopeId,
          expectedVersion,
          row: existing,
        });
      }
      if (existing.tier !== "brain")
        replacingBytes = Number(existing.size_bytes);
    } else if (expectedVersion !== undefined && expectedVersion !== 0) {
      throw await buildObjectConflictFailure(db, store, {
        objectId,
        scopeId: body.scopeId,
        expectedVersion,
        row: null,
      });
    }
  }

  const [plan, usage] = await Promise.all([
    resolveAccountPlan(db, userId, extension),
    computeTierUsage(db, userId),
  ]);
  enforceTierQuota(
    plan,
    body.tier,
    usage.archiveBytes + usage.mediaBytes,
    body.sizeBytes,
    replacingBytes,
  );

  const uploadId = randomUUID();
  const r2Key = cloudStateObjectR2Key(body.scopeId, objectId, uploadId);
  const expiresAt = new Date(Date.now() + UPLOAD_TICKET_SECONDS * 1000);

  await db
    .insertInto("cloud_state_uploads")
    .values({
      upload_id: uploadId,
      object_id: objectId,
      scope_id: body.scopeId,
      owner_user_id: userId,
      tier: body.tier,
      epoch: body.epoch,
      r2_key: r2Key,
      declared_size_bytes: body.sizeBytes,
      expires_at: expiresAt,
    })
    .execute();

  const uploadUrl = store.presignPut(r2Key, {
    expiresSeconds: UPLOAD_TICKET_SECONDS,
    contentLength: body.sizeBytes,
    contentType: "application/octet-stream",
  });

  return {
    uploadId,
    objectId,
    scopeId: body.scopeId,
    tier: body.tier,
    epoch: body.epoch,
    r2Key,
    uploadUrl,
    expiresAt: expiresAt.toISOString(),
  };
}

export async function commitObjectUpload(
  db: Kysely<Tables>,
  r2: R2Client | null,
  userId: string,
  objectId: string,
  body: CloudStateObjectUploadCommit,
  extension?: ServerExtension,
  log?: Logger,
  ifMatchHeader?: string,
): Promise<CloudStateObjectMeta> {
  const store = requireR2(r2);
  assertUuid(objectId, "objectId");
  assertUuid(body.uploadId, "uploadId");
  const expectedVersion = resolveExpectedVersion(
    body.expectedVersion,
    ifMatchHeader,
  );

  const upload = await db
    .selectFrom("cloud_state_uploads")
    .selectAll()
    .where("upload_id", "=", body.uploadId)
    .where("object_id", "=", objectId)
    .where("owner_user_id", "=", userId)
    .where("expires_at", ">", new Date())
    .executeTakeFirst();
  if (!upload) {
    throw new ApiFailure(
      404,
      "not_found",
      "Upload ticket not found or expired.",
    );
  }

  await authorizeScopeAccess(db, upload.scope_id, userId, "write", extension);

  const head = await store.head(upload.r2_key);
  if (!head) {
    throw new ApiFailure(
      404,
      "not_found",
      "Encrypted blob has not been uploaded to R2 yet.",
    );
  }
  const declaredSize = Number(upload.declared_size_bytes);
  if (head.size > declaredSize) {
    await store.delete(upload.r2_key).catch(() => {});
    throw new ApiFailure(
      413,
      "payload_too_large",
      "Uploaded blob exceeds the declared upload size.",
    );
  }
  if (head.size < 16) {
    throw new ApiFailure(
      400,
      "bad_request",
      "Uploaded blob is too small to be a valid AssetSeal ciphertext.",
    );
  }

  const plan = await resolveAccountPlan(db, userId, extension);
  const ttlExpiresAt = resolveTtlExpiresAt(
    plan,
    upload.tier,
    body.ttlSeconds,
    body.noExpiry,
  );

  const { meta, previousR2Key } = await db.transaction().execute(async (tx) => {
    const now = new Date();
    await authorizeScopeAccess(tx, upload.scope_id, userId, "write", extension);

    const finishCommit = async (
      row: CloudStateObjectRow,
      previousKey: string | null,
    ) => {
      const consumed = await tx
        .deleteFrom("cloud_state_uploads")
        .where("upload_id", "=", upload.upload_id)
        .where("expires_at", ">", now)
        .returning("upload_id")
        .executeTakeFirst();
      if (!consumed) {
        throw new ApiFailure(
          404,
          "not_found",
          "Upload ticket not found or expired.",
        );
      }
      return {
        meta: serializeObjectMeta(row),
        previousR2Key: previousKey !== upload.r2_key ? previousKey : null,
      };
    };

    if (expectedVersion === 0) {
      const usage = await computeTierUsage(tx, userId);
      enforceTierQuota(
        plan,
        upload.tier,
        usage.archiveBytes + usage.mediaBytes,
        head.size,
        0,
      );

      const inserted = await tx
        .insertInto("cloud_state_objects")
        .values({
          object_id: objectId,
          scope_id: upload.scope_id,
          owner_user_id: userId,
          tier: upload.tier,
          epoch: upload.epoch,
          version: 1,
          wrapped_dek: body.wrappedDek,
          r2_key: upload.r2_key,
          size_bytes: head.size,
          content_hmac: body.contentHmac,
          ttl_expires_at: ttlExpiresAt,
        })
        .onConflict((oc) => oc.column("object_id").doNothing())
        .returningAll()
        .executeTakeFirst();

      if (inserted) {
        return finishCommit(inserted, null);
      }

      const current = await tx
        .selectFrom("cloud_state_objects")
        .selectAll()
        .where("object_id", "=", objectId)
        .executeTakeFirst();
      if (!current) {
        throw await buildObjectConflictFailure(tx, store, {
          objectId,
          scopeId: upload.scope_id,
          expectedVersion: 0,
          row: null,
        });
      }
      if (current.scope_id !== upload.scope_id) {
        throw new ApiFailure(
          403,
          "forbidden",
          "objectId belongs to a different scope.",
        );
      }
      if (current.deleted_at !== null) {
        throw new ApiFailure(
          409,
          "conflict",
          "Cannot commit over a crypto-shredded object.",
        );
      }
      throw await buildObjectConflictFailure(tx, store, {
        objectId,
        scopeId: upload.scope_id,
        expectedVersion: 0,
        row: current,
      });
    }

    let existing = await tx
      .selectFrom("cloud_state_objects")
      .selectAll()
      .where("object_id", "=", objectId)
      .forUpdate()
      .executeTakeFirst();

    if (!existing) {
      if (expectedVersion !== undefined) {
        throw await buildObjectConflictFailure(tx, store, {
          objectId,
          scopeId: upload.scope_id,
          expectedVersion,
          row: null,
        });
      }

      const usage = await computeTierUsage(tx, userId);
      enforceTierQuota(
        plan,
        upload.tier,
        usage.archiveBytes + usage.mediaBytes,
        head.size,
        0,
      );

      const inserted = await tx
        .insertInto("cloud_state_objects")
        .values({
          object_id: objectId,
          scope_id: upload.scope_id,
          owner_user_id: userId,
          tier: upload.tier,
          epoch: upload.epoch,
          version: 1,
          wrapped_dek: body.wrappedDek,
          r2_key: upload.r2_key,
          size_bytes: head.size,
          content_hmac: body.contentHmac,
          ttl_expires_at: ttlExpiresAt,
        })
        .onConflict((oc) => oc.column("object_id").doNothing())
        .returningAll()
        .executeTakeFirst();

      if (inserted) {
        return finishCommit(inserted, null);
      }

      // Concurrent legacy create won the insert; lock the committed row and apply the update.
      existing = await tx
        .selectFrom("cloud_state_objects")
        .selectAll()
        .where("object_id", "=", objectId)
        .forUpdate()
        .executeTakeFirst();
      if (!existing) {
        throw await buildObjectConflictFailure(tx, store, {
          objectId,
          scopeId: upload.scope_id,
          expectedVersion: 0,
          row: null,
        });
      }
    }

    if (existing.scope_id !== upload.scope_id) {
      throw new ApiFailure(
        403,
        "forbidden",
        "objectId belongs to a different scope.",
      );
    }
    if (existing.deleted_at !== null) {
      throw new ApiFailure(
        409,
        "conflict",
        "Cannot commit over a crypto-shredded object.",
      );
    }
    if (expectedVersion !== undefined && existing.version !== expectedVersion) {
      throw await buildObjectConflictFailure(tx, store, {
        objectId,
        scopeId: upload.scope_id,
        expectedVersion,
        row: existing,
      });
    }

    const usage = await computeTierUsage(tx, userId);
    const replacingBytes =
      existing.tier !== "brain" ? Number(existing.size_bytes) : 0;
    enforceTierQuota(
      plan,
      upload.tier,
      usage.archiveBytes + usage.mediaBytes,
      head.size,
      replacingBytes,
    );

    let updateQuery = tx
      .updateTable("cloud_state_objects")
      .set({
        tier: upload.tier,
        epoch: upload.epoch,
        version: sql<number>`version + 1`,
        wrapped_dek: body.wrappedDek,
        r2_key: upload.r2_key,
        size_bytes: head.size,
        content_hmac: body.contentHmac,
        ttl_expires_at: ttlExpiresAt,
        updated_at: now,
      })
      .where("object_id", "=", objectId)
      .where("scope_id", "=", upload.scope_id)
      .where("deleted_at", "is", null);
    if (expectedVersion !== undefined) {
      updateQuery = updateQuery.where("version", "=", expectedVersion);
    }

    const updated = await updateQuery.returningAll().executeTakeFirst();
    if (!updated) {
      const latest = await tx
        .selectFrom("cloud_state_objects")
        .selectAll()
        .where("object_id", "=", objectId)
        .where("deleted_at", "is", null)
        .executeTakeFirst();
      throw await buildObjectConflictFailure(tx, store, {
        objectId,
        scopeId: upload.scope_id,
        expectedVersion: expectedVersion ?? existing.version,
        row: latest ?? null,
      });
    }

    return finishCommit(updated, existing.r2_key);
  });

  if (previousR2Key) {
    await store.delete(previousR2Key).catch((error: unknown) => {
      log?.warn(
        { err: error, key: previousR2Key },
        "failed to remove superseded cloud state R2 object",
      );
    });
  }

  return meta;
}

export async function listScopeObjects(
  db: Db,
  scopeId: string,
  userId: string,
  tier?: CloudStateTier,
  extension?: ServerExtension,
): Promise<CloudStateObjectList> {
  await authorizeScopeAccess(db, scopeId, userId, "read", extension);
  const now = new Date();
  let query = db
    .selectFrom("cloud_state_objects")
    .selectAll()
    .where("scope_id", "=", scopeId)
    .where("deleted_at", "is", null)
    .where((eb) =>
      eb.or([eb("ttl_expires_at", "is", null), eb("ttl_expires_at", ">", now)]),
    )
    .orderBy("updated_at", "desc")
    .limit(LIST_LIMIT);

  if (tier) query = query.where("tier", "=", tier);

  const rows = await query.execute();
  return {
    scopeId,
    objects: rows.map(serializeObjectMeta),
  };
}

export async function getCloudStateObject(
  db: Db,
  r2: R2Client | null,
  objectId: string,
  userId: string,
  extension?: ServerExtension,
): Promise<CloudStateObjectGet> {
  const store = requireR2(r2);
  assertUuid(objectId, "objectId");
  const now = new Date();

  const row = await db
    .selectFrom("cloud_state_objects")
    .selectAll()
    .where("object_id", "=", objectId)
    .where("deleted_at", "is", null)
    .where((eb) =>
      eb.or([eb("ttl_expires_at", "is", null), eb("ttl_expires_at", ">", now)]),
    )
    .executeTakeFirst();
  if (!row) {
    throw new ApiFailure(404, "not_found", "Cloud state object not found.");
  }

  await authorizeScopeAccess(db, row.scope_id, userId, "read", extension);

  const countRow = await db
    .selectFrom("cloud_state_deltas")
    .select(sql<number>`count(*)::int`.as("count"))
    .where("object_id", "=", objectId)
    .where("compacted_at", "is", null)
    .executeTakeFirst();

  const downloadUrl = store.presignGet(row.r2_key, {
    expiresSeconds: DOWNLOAD_PRESIGN_SECONDS,
    responseContentType: "application/octet-stream",
  });
  const downloadExpiresAt = new Date(
    Date.now() + DOWNLOAD_PRESIGN_SECONDS * 1000,
  );

  return {
    object: serializeObjectMeta(row),
    downloadUrl,
    downloadExpiresAt: downloadExpiresAt.toISOString(),
    uncompactedDeltaCount: countRow?.count ?? 0,
  };
}

export async function deleteObjectCryptoShred(
  db: Kysely<Tables>,
  r2: R2Client | null,
  objectId: string,
  userId: string,
  log?: Logger,
  extension?: ServerExtension,
  ifMatchHeader?: string,
): Promise<CloudStateObjectDeleteResult> {
  assertUuid(objectId, "objectId");
  const expectedVersion = resolveExpectedVersion(undefined, ifMatchHeader, {
    min: 1,
  });

  const { r2Key, shreddedAt } = await db.transaction().execute(async (tx) => {
    const row = await tx
      .selectFrom("cloud_state_objects")
      .selectAll()
      .where("object_id", "=", objectId)
      .where("deleted_at", "is", null)
      .forUpdate()
      .executeTakeFirst();

    if (!row) {
      throw new ApiFailure(404, "not_found", "Cloud state object not found.");
    }

    const membership = await authorizeScopeAccess(
      tx,
      row.scope_id,
      userId,
      "write",
      extension,
    );
    if (row.owner_user_id !== userId && membership.role !== "owner") {
      throw new ApiFailure(
        403,
        "forbidden",
        "Only the object owner or scope owner may shred this object.",
      );
    }

    if (expectedVersion !== undefined && row.version !== expectedVersion) {
      throw await buildObjectConflictFailure(tx, r2, {
        objectId,
        scopeId: row.scope_id,
        expectedVersion,
        row,
      });
    }

    const now = new Date();
    // Instant crypto-shredding: immediately erase wrapped_dek and mark deleted.
    let shredQuery = tx
      .updateTable("cloud_state_objects")
      .set({
        wrapped_dek: null,
        deleted_at: now,
        updated_at: now,
      })
      .where("object_id", "=", objectId)
      .where("deleted_at", "is", null);
    if (expectedVersion !== undefined) {
      shredQuery = shredQuery.where("version", "=", expectedVersion);
    }
    const shredded = await shredQuery.returning("object_id").executeTakeFirst();
    if (!shredded) {
      throw await buildObjectConflictFailure(tx, r2, {
        objectId,
        scopeId: row.scope_id,
        expectedVersion: expectedVersion ?? row.version,
        row,
      });
    }

    await tx
      .deleteFrom("cloud_state_deltas")
      .where("object_id", "=", objectId)
      .execute();
    await tx
      .deleteFrom("cloud_state_uploads")
      .where("object_id", "=", objectId)
      .execute();

    return { r2Key: row.r2_key, shreddedAt: now };
  });

  let r2Deleted = false;
  if (r2) {
    try {
      await r2.delete(r2Key);
      r2Deleted = true;
      await db
        .updateTable("cloud_state_objects")
        .set({ r2_deleted_at: new Date() })
        .where("object_id", "=", objectId)
        .execute();
    } catch (error) {
      log?.warn(
        { err: error, objectId, r2Key },
        "failed immediate R2 deletion after crypto-shredding; scheduled for background sweep",
      );
    }
  }

  return {
    objectId,
    shreddedAt: shreddedAt.toISOString(),
    r2Deleted,
  };
}

export async function appendObjectDelta(
  db: Kysely<Tables>,
  objectId: string,
  userId: string,
  body: CloudStateDeltaAppend,
  extension?: ServerExtension,
): Promise<CloudStateDelta> {
  assertUuid(objectId, "objectId");

  return db.transaction().execute(async (tx) => {
    const obj = await tx
      .selectFrom("cloud_state_objects")
      .select(["object_id", "scope_id", "deleted_at", "ttl_expires_at"])
      .where("object_id", "=", objectId)
      .where("deleted_at", "is", null)
      .forUpdate()
      .executeTakeFirst();

    if (!obj || (obj.ttl_expires_at && obj.ttl_expires_at <= new Date())) {
      throw new ApiFailure(404, "not_found", "Cloud state object not found.");
    }

    await authorizeScopeAccess(tx, obj.scope_id, userId, "write", extension);

    const stats = await tx
      .selectFrom("cloud_state_deltas")
      .select([
        sql<number>`count(*) filter (where compacted_at is null)::int`.as(
          "uncompacted",
        ),
        sql<number>`coalesce(max(seq), 0)::int`.as("max_seq"),
      ])
      .where("object_id", "=", objectId)
      .executeTakeFirstOrThrow();

    if (stats.uncompacted >= MAX_UNCOMPACTED_DELTAS) {
      throw new ApiFailure(
        409,
        "conflict",
        "Hot delta buffer is full; compact into R2 before appending more deltas.",
      );
    }

    const seq = body.seq ?? stats.max_seq + 1;
    const sizeBytes = Buffer.byteLength(body.sealedDelta, "utf8");

    const inserted = await tx
      .insertInto("cloud_state_deltas")
      .values({
        object_id: objectId,
        scope_id: obj.scope_id,
        owner_user_id: userId,
        seq,
        epoch: body.epoch,
        sealed_delta: body.sealedDelta,
        size_bytes: sizeBytes,
      })
      .onConflict((oc) => oc.columns(["object_id", "seq"]).doNothing())
      .returningAll()
      .executeTakeFirst();

    if (!inserted) {
      throw new ApiFailure(
        409,
        "conflict",
        `Delta seq ${seq} already exists for this object.`,
      );
    }

    await tx
      .updateTable("cloud_state_objects")
      .set({ updated_at: new Date() })
      .where("object_id", "=", objectId)
      .execute();

    return serializeDelta(inserted);
  });
}

export async function listObjectDeltas(
  db: Db,
  objectId: string,
  userId: string,
  afterSeq?: string,
  extension?: ServerExtension,
): Promise<CloudStateDeltaList> {
  assertUuid(objectId, "objectId");
  const now = new Date();
  const obj = await db
    .selectFrom("cloud_state_objects")
    .select(["object_id", "scope_id"])
    .where("object_id", "=", objectId)
    .where("deleted_at", "is", null)
    .where((eb) =>
      eb.or([eb("ttl_expires_at", "is", null), eb("ttl_expires_at", ">", now)]),
    )
    .executeTakeFirst();
  if (!obj) {
    throw new ApiFailure(404, "not_found", "Cloud state object not found.");
  }

  await authorizeScopeAccess(db, obj.scope_id, userId, "read", extension);

  let query = db
    .selectFrom("cloud_state_deltas")
    .selectAll()
    .where("object_id", "=", objectId)
    .where("compacted_at", "is", null)
    .orderBy("seq", "asc")
    .limit(LIST_LIMIT);

  if (afterSeq !== undefined) {
    if (!/^[0-9]{1,10}$/.test(afterSeq)) {
      throw new ApiFailure(400, "bad_request", "Invalid afterSeq cursor.");
    }
    query = query.where("seq", ">", Number(afterSeq));
  }

  const rows = await query.execute();
  return {
    objectId,
    scopeId: obj.scope_id,
    deltas: rows.map(serializeDelta),
  };
}

export async function compactObjectDeltas(
  db: Kysely<Tables>,
  r2: R2Client | null,
  objectId: string,
  userId: string,
  body: CloudStateCompactRequest,
  extension?: ServerExtension,
  log?: Logger,
  ifMatchHeader?: string,
): Promise<CloudStateCompactResult> {
  const store = requireR2(r2);
  assertUuid(objectId, "objectId");
  assertUuid(body.uploadId, "uploadId");
  const expectedVersion = resolveExpectedVersion(
    body.expectedVersion,
    ifMatchHeader,
    { min: 1 },
  );

  const upload = await db
    .selectFrom("cloud_state_uploads")
    .selectAll()
    .where("upload_id", "=", body.uploadId)
    .where("object_id", "=", objectId)
    .where("owner_user_id", "=", userId)
    .where("expires_at", ">", new Date())
    .executeTakeFirst();
  if (!upload) {
    throw new ApiFailure(
      404,
      "not_found",
      "Compaction upload ticket not found or expired.",
    );
  }

  await authorizeScopeAccess(db, upload.scope_id, userId, "write", extension);

  const head = await store.head(upload.r2_key);
  if (!head) {
    throw new ApiFailure(
      404,
      "not_found",
      "Compacted R2 blob has not been uploaded yet.",
    );
  }
  if (head.size > Number(upload.declared_size_bytes)) {
    await store.delete(upload.r2_key).catch(() => {});
    throw new ApiFailure(
      413,
      "payload_too_large",
      "Uploaded compacted blob exceeds declared size.",
    );
  }
  if (head.size < 16) {
    throw new ApiFailure(
      400,
      "bad_request",
      "Compacted blob is too small to be a valid AssetSeal ciphertext.",
    );
  }

  const plan = await resolveAccountPlan(db, userId, extension);

  const { meta, compactedDeltas, previousR2Key } = await db
    .transaction()
    .execute(async (tx) => {
      const now = new Date();
      const obj = await tx
        .selectFrom("cloud_state_objects")
        .selectAll()
        .where("object_id", "=", objectId)
        .where("deleted_at", "is", null)
        .forUpdate()
        .executeTakeFirst();

      if (!obj || (obj.ttl_expires_at && obj.ttl_expires_at <= now)) {
        throw new ApiFailure(404, "not_found", "Cloud state object not found.");
      }
      if (obj.scope_id !== upload.scope_id) {
        throw new ApiFailure(
          403,
          "forbidden",
          "Upload scope does not match target object scope.",
        );
      }
      await authorizeScopeAccess(tx, obj.scope_id, userId, "write", extension);

      if (expectedVersion !== undefined && obj.version !== expectedVersion) {
        throw await buildObjectConflictFailure(tx, store, {
          objectId,
          scopeId: obj.scope_id,
          expectedVersion,
          row: obj,
        });
      }

      const usage = await computeTierUsage(tx, userId);
      const replacingBytes = obj.tier !== "brain" ? Number(obj.size_bytes) : 0;
      enforceTierQuota(
        plan,
        obj.tier,
        usage.archiveBytes + usage.mediaBytes,
        head.size,
        replacingBytes,
      );

      let compactUpdate = tx
        .updateTable("cloud_state_objects")
        .set({
          epoch: body.epoch,
          version: sql<number>`version + 1`,
          wrapped_dek: body.wrappedDek,
          r2_key: upload.r2_key,
          size_bytes: head.size,
          content_hmac: body.contentHmac,
          updated_at: now,
        })
        .where("object_id", "=", objectId)
        .where("scope_id", "=", upload.scope_id)
        .where("deleted_at", "is", null);
      if (expectedVersion !== undefined) {
        compactUpdate = compactUpdate.where("version", "=", expectedVersion);
      }
      const updated = await compactUpdate.returningAll().executeTakeFirst();
      if (!updated) {
        const latest = await tx
          .selectFrom("cloud_state_objects")
          .selectAll()
          .where("object_id", "=", objectId)
          .where("deleted_at", "is", null)
          .executeTakeFirst();
        throw await buildObjectConflictFailure(tx, store, {
          objectId,
          scopeId: obj.scope_id,
          expectedVersion: expectedVersion ?? obj.version,
          row: latest ?? null,
        });
      }

      const cleared = await tx
        .deleteFrom("cloud_state_deltas")
        .where("object_id", "=", objectId)
        .where("compacted_at", "is", null)
        .where("seq", "<=", body.upToSeq)
        .returning("id")
        .execute();

      const consumed = await tx
        .deleteFrom("cloud_state_uploads")
        .where("upload_id", "=", upload.upload_id)
        .where("expires_at", ">", now)
        .returning("upload_id")
        .executeTakeFirst();
      if (!consumed) {
        throw new ApiFailure(
          404,
          "not_found",
          "Compaction upload ticket not found or expired.",
        );
      }

      return {
        meta: serializeObjectMeta(updated),
        compactedDeltas: cleared.length,
        previousR2Key: obj.r2_key !== upload.r2_key ? obj.r2_key : null,
      };
    });

  let previousR2Deleted = false;
  if (previousR2Key) {
    try {
      await store.delete(previousR2Key);
      previousR2Deleted = true;
    } catch (error) {
      log?.warn(
        { err: error, key: previousR2Key },
        "failed to delete previous R2 object after compaction",
      );
    }
  }

  return {
    object: meta,
    compactedDeltas,
    previousR2Deleted,
  };
}

/**
 * Background maintenance for Cloud State:
 * 1. Crypto-shreds objects whose Tier 2 TTL has expired.
 * 2. Deletes R2 blobs for crypto-shredded objects whose immediate delete failed.
 * 3. Purges expired uncommitted upload tickets (and any orphan R2 objects).
 */
export async function sweepCloudState(
  db: Kysely<Tables>,
  r2: R2Client | null,
  log: Logger,
): Promise<{
  shreddedExpired: number;
  deletedR2: number;
  expiredUploads: number;
}> {
  const now = new Date();

  const expiredObjects = await db
    .updateTable("cloud_state_objects")
    .set({
      wrapped_dek: null,
      deleted_at: now,
      updated_at: now,
    })
    .where("deleted_at", "is", null)
    .where("ttl_expires_at", "is not", null)
    .where("ttl_expires_at", "<=", now)
    .returning("object_id")
    .execute();

  if (expiredObjects.length > 0) {
    await db
      .deleteFrom("cloud_state_deltas")
      .where(
        "object_id",
        "in",
        expiredObjects.map((o) => o.object_id),
      )
      .execute();
  }

  let deletedR2 = 0;
  if (r2) {
    const pending = await db
      .selectFrom("cloud_state_objects")
      .select(["object_id", "r2_key"])
      .where("deleted_at", "is not", null)
      .where("r2_deleted_at", "is", null)
      .orderBy("deleted_at", "asc")
      .limit(100)
      .execute();

    for (const row of pending) {
      try {
        await r2.delete(row.r2_key);
        await db
          .updateTable("cloud_state_objects")
          .set({ r2_deleted_at: new Date() })
          .where("object_id", "=", row.object_id)
          .execute();
        deletedR2++;
      } catch (error) {
        log.warn(
          { err: error, objectId: row.object_id, key: row.r2_key },
          "cloud state R2 sweep deletion failed",
        );
      }
    }
  }

  const expiredUploads = await db
    .deleteFrom("cloud_state_uploads")
    .where("expires_at", "<=", now)
    .returning("r2_key")
    .execute();

  if (r2 && expiredUploads.length > 0) {
    await r2
      .deleteMany(expiredUploads.map((u) => u.r2_key))
      .catch((error: unknown) => {
        log.warn(
          { err: error },
          "failed to sweep orphan cloud state upload R2 objects",
        );
      });
  }

  return {
    shreddedExpired: expiredObjects.length,
    deletedR2,
    expiredUploads: expiredUploads.length,
  };
}
