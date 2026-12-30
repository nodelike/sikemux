import { createHash } from "node:crypto";
import { sql, type Kysely, type Transaction } from "kysely";
import type {
  AccountKeySlot,
  AccountKeySlotInput,
  AccountKeybag,
  AccountKeybagPut,
  CloudStateKdfParams,
  KeyTransparencyEntry,
  KeyTransparencyEventType,
  KeyTransparencyLog,
  ScopeEpoch,
  ScopeEpochCreate,
  ScopeEpochWrap,
  ScopeEpochWrapInput,
  ScopeEpochWrapsPut,
  ScopeMember,
  ScopeMemberList,
  ScopeMemberRevoke,
  ScopeMemberRevokeResult,
  UserIdentityKey,
  UserIdentityKeyPut,
} from "@sikemux/protocol";

import type { Tables } from "../db.ts";
import type { CloudStateScopeAction, ServerExtension } from "../extension.ts";
import { ApiFailure } from "../http.ts";

export const SCOPE_ID_RE =
  /^(personal|org|space|project):[A-Za-z0-9_.:-]{1,128}$/;
export const UUID_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
export const GENESIS_HASH = "0".repeat(64);
const KT_PAGE_LIMIT = 200;

type Db = Kysely<Tables> | Transaction<Tables>;

export function assertScopeId(scopeId: string): string {
  if (!SCOPE_ID_RE.test(scopeId))
    throw new ApiFailure(400, "bad_request", "Invalid scopeId format.");
  return scopeId;
}

export function assertUuid(value: string, label: string): string {
  if (!UUID_RE.test(value))
    throw new ApiFailure(400, "bad_request", `Invalid ${label} UUID.`);
  return value;
}

export function assertPersonalScopeOwnership(
  scopeId: string,
  userId: string,
): void {
  if (scopeId.startsWith("personal:") && scopeId !== `personal:${userId}`) {
    throw new ApiFailure(
      403,
      "forbidden",
      "You cannot access another account's personal scope.",
    );
  }
}

function serializeSlot(row: {
  id: string;
  slot_type: AccountKeySlot["slotType"];
  slot_ref: string | null;
  wrapped_ark: string;
  kdf_params: Record<string, unknown>;
  aad_context: string;
  created_by: string;
  revoked_at: Date | null;
  created_at: Date;
  updated_at: Date;
}): AccountKeySlot {
  return {
    id: row.id,
    slotType: row.slot_type,
    slotRef: row.slot_ref,
    wrappedArk: row.wrapped_ark,
    kdfParams: row.kdf_params as CloudStateKdfParams,
    aadContext: row.aad_context,
    createdBy: row.created_by,
    revokedAt: row.revoked_at ? row.revoked_at.toISOString() : null,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

function serializeIdentityKey(row: {
  user_id: string;
  key_version: number;
  ed25519_pub: string;
  x25519_pub: string;
  pq_pub: string | null;
  binding_signature: string;
  created_at: Date;
  rotated_at: Date | null;
}): UserIdentityKey {
  return {
    userId: row.user_id,
    keyVersion: row.key_version,
    ed25519Pub: row.ed25519_pub,
    x25519Pub: row.x25519_pub,
    pqPub: row.pq_pub,
    bindingSignature: row.binding_signature,
    createdAt: row.created_at.toISOString(),
    rotatedAt: row.rotated_at ? row.rotated_at.toISOString() : null,
  };
}

function serializeKtEntry(row: {
  id: string;
  scope_id: string | null;
  user_id: string;
  event_type: KeyTransparencyEventType;
  key_version: number;
  ed25519_pub: string;
  x25519_pub: string;
  pq_pub: string | null;
  binding_signature: string;
  prev_hash: string;
  entry_hash: string;
  actor_user_id: string;
  created_at: Date;
}): KeyTransparencyEntry {
  return {
    id: String(row.id),
    scopeId: row.scope_id,
    userId: row.user_id,
    eventType: row.event_type,
    keyVersion: row.key_version,
    ed25519Pub: row.ed25519_pub,
    x25519Pub: row.x25519_pub,
    pqPub: row.pq_pub,
    bindingSignature: row.binding_signature,
    prevHash: row.prev_hash,
    entryHash: row.entry_hash,
    actorUserId: row.actor_user_id,
    createdAt: row.created_at.toISOString(),
  };
}

export function computeKeyTransparencyHash(input: {
  prevHash: string;
  scopeId: string | null;
  userId: string;
  eventType: KeyTransparencyEventType;
  keyVersion: number;
  ed25519Pub: string;
  x25519Pub: string;
  pqPub: string | null;
  bindingSignature: string;
  actorUserId: string;
}): string {
  const payload = [
    "sikemux-kt-v1",
    input.prevHash,
    input.scopeId ?? "",
    input.userId,
    input.eventType,
    String(input.keyVersion),
    input.ed25519Pub,
    input.x25519Pub,
    input.pqPub ?? "",
    input.bindingSignature,
    input.actorUserId,
  ].join("|");
  return createHash("sha256").update(payload).digest("hex");
}

export async function appendTransparencyEntry(
  tx: Transaction<Tables>,
  input: {
    scopeId: string | null;
    userId: string;
    eventType: KeyTransparencyEventType;
    keyVersion: number;
    ed25519Pub: string;
    x25519Pub: string;
    pqPub: string | null;
    bindingSignature: string;
    actorUserId: string;
  },
): Promise<void> {
  const lockKey = `kt:${input.scopeId ?? "global"}`;
  await sql`select pg_advisory_xact_lock(hashtext(${lockKey}))`.execute(tx);

  let prevQuery = tx
    .selectFrom("key_transparency_log")
    .select("entry_hash")
    .orderBy("id", "desc")
    .limit(1);
  prevQuery =
    input.scopeId === null
      ? prevQuery.where("scope_id", "is", null)
      : prevQuery.where("scope_id", "=", input.scopeId);
  const prev = await prevQuery.executeTakeFirst();
  const prevHash = prev?.entry_hash ?? GENESIS_HASH;
  const entryHash = computeKeyTransparencyHash({
    prevHash,
    ...input,
  });

  await tx
    .insertInto("key_transparency_log")
    .values({
      scope_id: input.scopeId,
      user_id: input.userId,
      event_type: input.eventType,
      key_version: input.keyVersion,
      ed25519_pub: input.ed25519Pub,
      x25519_pub: input.x25519Pub,
      pq_pub: input.pqPub,
      binding_signature: input.bindingSignature,
      prev_hash: prevHash,
      entry_hash: entryHash,
      actor_user_id: input.actorUserId,
    })
    .execute();
}

export async function getKeybag(
  db: Db,
  userId: string,
): Promise<AccountKeybag | null> {
  const bag = await db
    .selectFrom("account_keybags")
    .selectAll()
    .where("user_id", "=", userId)
    .executeTakeFirst();
  if (!bag) return null;

  const slots = await db
    .selectFrom("account_key_slots")
    .selectAll()
    .where("user_id", "=", userId)
    .orderBy("created_at", "asc")
    .orderBy("id", "asc")
    .execute();

  return {
    userId: bag.user_id,
    version: bag.version,
    arkFingerprint: bag.ark_fingerprint,
    updatedBy: bag.updated_by,
    createdAt: bag.created_at.toISOString(),
    updatedAt: bag.updated_at.toISOString(),
    slots: slots.map(serializeSlot),
  };
}

function validateDistinctSlots(slots: AccountKeySlotInput[]): void {
  const seenIds = new Set<string>();
  const seenRefs = new Set<string>();
  for (const slot of slots) {
    if (seenIds.has(slot.id)) {
      throw new ApiFailure(400, "bad_request", `Duplicate slot id ${slot.id}.`);
    }
    seenIds.add(slot.id);
    if (slot.slotRef !== null) {
      const key = `${slot.slotType}:${slot.slotRef}`;
      if (seenRefs.has(key)) {
        throw new ApiFailure(
          400,
          "bad_request",
          `Duplicate active slotRef for ${slot.slotType}.`,
        );
      }
      seenRefs.add(key);
    }
  }
}

export async function putKeybag(
  db: Kysely<Tables>,
  userId: string,
  actor: string,
  body: AccountKeybagPut,
  expectedVersionOverride?: number,
): Promise<{ keybag: AccountKeybag; created: boolean }> {
  validateDistinctSlots(body.slots);
  const expectedVersion = expectedVersionOverride ?? body.expectedVersion;
  return db.transaction().execute(async (tx) => {
    let existing = await tx
      .selectFrom("account_keybags")
      .selectAll()
      .where("user_id", "=", userId)
      .forUpdate()
      .executeTakeFirst();

    let created = false;
    if (!existing) {
      if (expectedVersion !== undefined && expectedVersion !== 0) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected keybag version ${expectedVersion}, found 0.`,
        );
      }
      const inserted = await tx
        .insertInto("account_keybags")
        .values({
          user_id: userId,
          version: 1,
          ark_fingerprint: body.arkFingerprint,
          updated_by: actor,
        })
        .onConflict((oc) => oc.column("user_id").doNothing())
        .returningAll()
        .executeTakeFirst();

      if (inserted) {
        created = true;
      } else {
        existing = await tx
          .selectFrom("account_keybags")
          .selectAll()
          .where("user_id", "=", userId)
          .forUpdate()
          .executeTakeFirst();
        if (expectedVersion !== undefined) {
          throw new ApiFailure(
            409,
            "conflict",
            `Expected keybag version ${expectedVersion}, found ${existing?.version ?? 1}.`,
          );
        }
      }
    }

    if (!created) {
      if (!existing) {
        throw new ApiFailure(
          409,
          "conflict",
          "Keybag changed concurrently; retry.",
        );
      }
      if (
        expectedVersion !== undefined &&
        existing.version !== expectedVersion
      ) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected keybag version ${expectedVersion}, found ${existing.version}.`,
        );
      }
      let updateQuery = tx
        .updateTable("account_keybags")
        .set({
          version: sql<number>`version + 1`,
          ark_fingerprint: body.arkFingerprint,
          updated_by: actor,
          updated_at: new Date(),
        })
        .where("user_id", "=", userId);
      if (expectedVersion !== undefined) {
        updateQuery = updateQuery.where("version", "=", expectedVersion);
      }
      const updated = await updateQuery.returning("version").executeTakeFirst();
      if (!updated) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected keybag version ${expectedVersion ?? existing.version}, keybag was updated concurrently.`,
        );
      }
      await tx
        .deleteFrom("account_key_slots")
        .where("user_id", "=", userId)
        .execute();
    }

    const insertedSlots = await tx
      .insertInto("account_key_slots")
      .values(
        body.slots.map((slot) => ({
          id: slot.id,
          user_id: userId,
          slot_type: slot.slotType,
          slot_ref: slot.slotRef,
          wrapped_ark: slot.wrappedArk,
          kdf_params: JSON.stringify(slot.kdfParams),
          aad_context: slot.aadContext,
          created_by: actor,
        })),
      )
      .onConflict((oc) => oc.doNothing())
      .returning("id")
      .execute();

    if (insertedSlots.length !== body.slots.length) {
      throw new ApiFailure(
        409,
        "conflict",
        "One of the slot IDs is already in use.",
      );
    }

    const keybag = await getKeybag(tx, userId);
    if (!keybag) throw new Error("keybag disappeared inside transaction");
    return { keybag, created };
  });
}

export async function addKeySlot(
  db: Kysely<Tables>,
  userId: string,
  actor: string,
  slot: AccountKeySlotInput,
): Promise<AccountKeySlot> {
  return db.transaction().execute(async (tx) => {
    const bag = await tx
      .selectFrom("account_keybags")
      .select("version")
      .where("user_id", "=", userId)
      .forUpdate()
      .executeTakeFirst();
    if (!bag) {
      throw new ApiFailure(
        404,
        "not_found",
        "Initialize the account keybag before adding slots.",
      );
    }

    const inserted = await tx
      .insertInto("account_key_slots")
      .values({
        id: slot.id,
        user_id: userId,
        slot_type: slot.slotType,
        slot_ref: slot.slotRef,
        wrapped_ark: slot.wrappedArk,
        kdf_params: JSON.stringify(slot.kdfParams),
        aad_context: slot.aadContext,
        created_by: actor,
      })
      .onConflict((oc) => oc.doNothing())
      .returningAll()
      .executeTakeFirst();
    if (!inserted) {
      throw new ApiFailure(
        409,
        "conflict",
        "A slot with this id or active slotRef already exists.",
      );
    }

    await tx
      .updateTable("account_keybags")
      .set({
        version: sql<number>`version + 1`,
        updated_by: actor,
        updated_at: new Date(),
      })
      .where("user_id", "=", userId)
      .execute();

    return serializeSlot(inserted);
  });
}

export async function revokeKeySlot(
  db: Kysely<Tables>,
  userId: string,
  actor: string,
  slotId: string,
): Promise<void> {
  assertUuid(slotId, "slotId");
  await db.transaction().execute(async (tx) => {
    const bag = await tx
      .selectFrom("account_keybags")
      .select("version")
      .where("user_id", "=", userId)
      .forUpdate()
      .executeTakeFirst();
    if (!bag) {
      throw new ApiFailure(404, "not_found", "Account key slot not found.");
    }

    const updated = await tx
      .updateTable("account_key_slots")
      .set({
        revoked_at: new Date(),
        updated_at: new Date(),
      })
      .where("id", "=", slotId)
      .where("user_id", "=", userId)
      .where("revoked_at", "is", null)
      .returning("id")
      .executeTakeFirst();

    if (!updated) {
      throw new ApiFailure(404, "not_found", "Account key slot not found.");
    }

    await tx
      .updateTable("account_keybags")
      .set({
        version: bag.version + 1,
        updated_by: actor,
        updated_at: new Date(),
      })
      .where("user_id", "=", userId)
      .execute();
  });
}

export async function putUserIdentityKey(
  db: Kysely<Tables>,
  userId: string,
  body: UserIdentityKeyPut,
  expectedVersionOverride?: number,
): Promise<{ key: UserIdentityKey; created: boolean }> {
  const expectedVersion = expectedVersionOverride ?? body.expectedVersion;
  return db.transaction().execute(async (tx) => {
    let existing = await tx
      .selectFrom("user_identity_keys")
      .selectAll()
      .where("user_id", "=", userId)
      .forUpdate()
      .executeTakeFirst();

    let created = false;
    let row;
    if (!existing) {
      if (expectedVersion !== undefined && expectedVersion !== 0) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected identity key version ${expectedVersion}, found 0.`,
        );
      }
      const inserted = await tx
        .insertInto("user_identity_keys")
        .values({
          user_id: userId,
          key_version: 1,
          ed25519_pub: body.ed25519Pub,
          x25519_pub: body.x25519Pub,
          pq_pub: body.pqPub,
          binding_signature: body.bindingSignature,
        })
        .onConflict((oc) => oc.column("user_id").doNothing())
        .returningAll()
        .executeTakeFirst();

      if (inserted) {
        created = true;
        row = inserted;
      } else {
        existing = await tx
          .selectFrom("user_identity_keys")
          .selectAll()
          .where("user_id", "=", userId)
          .forUpdate()
          .executeTakeFirst();
        if (expectedVersion !== undefined) {
          throw new ApiFailure(
            409,
            "conflict",
            `Expected identity key version ${expectedVersion}, found ${existing?.key_version ?? 1}.`,
          );
        }
      }
    }

    if (!row) {
      if (!existing) {
        throw new ApiFailure(
          409,
          "conflict",
          "Identity key changed concurrently; retry.",
        );
      }
      if (
        expectedVersion !== undefined &&
        existing.key_version !== expectedVersion
      ) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected identity key version ${expectedVersion}, found ${existing.key_version}.`,
        );
      }
      const now = new Date();
      let updateQuery = tx
        .updateTable("user_identity_keys")
        .set({
          key_version: sql<number>`key_version + 1`,
          ed25519_pub: body.ed25519Pub,
          x25519_pub: body.x25519Pub,
          pq_pub: body.pqPub,
          binding_signature: body.bindingSignature,
          rotated_at: now,
        })
        .where("user_id", "=", userId);
      if (expectedVersion !== undefined) {
        updateQuery = updateQuery.where("key_version", "=", expectedVersion);
      }
      row = await updateQuery.returningAll().executeTakeFirst();
      if (!row) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected identity key version ${expectedVersion ?? existing.key_version}, identity key was updated concurrently.`,
        );
      }
    }

    const eventType: KeyTransparencyEventType = created ? "bind" : "rotate";
    await appendTransparencyEntry(tx, {
      scopeId: null,
      userId,
      eventType,
      keyVersion: row.key_version,
      ed25519Pub: row.ed25519_pub,
      x25519Pub: row.x25519_pub,
      pqPub: row.pq_pub,
      bindingSignature: row.binding_signature,
      actorUserId: userId,
    });

    const activeScopes = await tx
      .selectFrom("scope_members")
      .select("scope_id")
      .where("user_id", "=", userId)
      .where("revoked_at", "is", null)
      .orderBy("scope_id", "asc")
      .execute();

    for (const { scope_id } of activeScopes) {
      await appendTransparencyEntry(tx, {
        scopeId: scope_id,
        userId,
        eventType,
        keyVersion: row.key_version,
        ed25519Pub: row.ed25519_pub,
        x25519Pub: row.x25519_pub,
        pqPub: row.pq_pub,
        bindingSignature: row.binding_signature,
        actorUserId: userId,
      });
    }

    return { key: serializeIdentityKey(row), created };
  });
}

export async function getUserIdentityKey(
  db: Db,
  targetUserId: string,
): Promise<UserIdentityKey | null> {
  const row = await db
    .selectFrom("user_identity_keys")
    .selectAll()
    .where("user_id", "=", targetUserId)
    .executeTakeFirst();
  return row ? serializeIdentityKey(row) : null;
}

export async function requireActiveScopeMember(
  db: Db,
  scopeId: string,
  userId: string,
): Promise<{ role: "owner" | "member" }> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, userId);
  const member = await db
    .selectFrom("scope_members")
    .select(["role", "revoked_at"])
    .where("scope_id", "=", scopeId)
    .where("user_id", "=", userId)
    .executeTakeFirst();
  if (!member || member.revoked_at !== null) {
    throw new ApiFailure(
      403,
      "forbidden",
      "You are not an active member of this scope.",
    );
  }
  return { role: member.role };
}

export async function authorizeScopeAccess(
  db: Db,
  scopeId: string,
  userId: string,
  action: CloudStateScopeAction,
  extension?: ServerExtension,
  wrapMemberUserIds?: readonly string[],
): Promise<{
  role: "owner" | "member";
  viaExtension: boolean;
  eligibleUserIds?: ReadonlySet<string>;
}> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, userId);

  if (extension?.cloudStateScope?.authorize) {
    const decision = await extension.cloudStateScope.authorize(db, {
      scopeId,
      userId,
      action,
      ...(wrapMemberUserIds !== undefined ? { wrapMemberUserIds } : {}),
    });
    if (decision !== null) {
      if (!decision.allowed) {
        throw new ApiFailure(
          403,
          "forbidden",
          decision.reason ??
            "You do not have access to this cloud state scope.",
        );
      }
      const eligible = decision.eligibleUserIds
        ? new Set(decision.eligibleUserIds)
        : undefined;
      if (wrapMemberUserIds && eligible) {
        for (const memberId of wrapMemberUserIds) {
          if (!eligible.has(memberId)) {
            throw new ApiFailure(
              403,
              "forbidden",
              `Member ${memberId} is not authorized to receive keys for this scope.`,
            );
          }
        }
      }
      return {
        role: decision.role,
        viaExtension: true,
        ...(eligible !== undefined ? { eligibleUserIds: eligible } : {}),
      };
    }
  }

  if (action === "bootstrap") {
    return { role: "owner", viaExtension: false };
  }
  const membership = await requireActiveScopeMember(db, scopeId, userId);
  if (action === "manage" && membership.role !== "owner") {
    throw new ApiFailure(
      403,
      "forbidden",
      "Only the scope owner may manage this scope.",
    );
  }
  return { role: membership.role, viaExtension: false };
}

function validateUniqueWrapMembers(wraps: ScopeEpochWrapInput[]): void {
  const seen = new Set<string>();
  for (const wrap of wraps) {
    if (seen.has(wrap.memberUserId)) {
      throw new ApiFailure(
        400,
        "bad_request",
        `Duplicate wrap for member ${wrap.memberUserId}.`,
      );
    }
    seen.add(wrap.memberUserId);
  }
}

async function buildScopeEpochResponse(
  db: Db,
  scopeId: string,
  epochNumber: number,
  userId: string,
): Promise<ScopeEpoch | null> {
  const epoch = await db
    .selectFrom("scope_epochs")
    .selectAll()
    .where("scope_id", "=", scopeId)
    .where("epoch", "=", epochNumber)
    .executeTakeFirst();
  if (!epoch) return null;

  const [myWrapRow, countRow] = await Promise.all([
    db
      .selectFrom("scope_epoch_wraps")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .where("epoch", "=", epochNumber)
      .where("member_user_id", "=", userId)
      .where("revoked_at", "is", null)
      .executeTakeFirst(),
    db
      .selectFrom("scope_epoch_wraps")
      .select(sql<number>`count(*)::int`.as("count"))
      .where("scope_id", "=", scopeId)
      .where("epoch", "=", epochNumber)
      .where("revoked_at", "is", null)
      .executeTakeFirst(),
  ]);

  const myWrap: ScopeEpochWrap | null = myWrapRow
    ? {
        memberUserId: myWrapRow.member_user_id,
        recipientKeyVersion: myWrapRow.recipient_key_version,
        wrappedEpochKey: myWrapRow.wrapped_epoch_key,
        wrappedBy: myWrapRow.wrapped_by,
        createdAt: myWrapRow.created_at.toISOString(),
      }
    : null;

  return {
    scopeId: epoch.scope_id,
    epoch: epoch.epoch,
    ownerUserId: epoch.owner_user_id,
    shareHistory: epoch.share_history,
    rotateRequired: epoch.rotate_required,
    orgRecoverySlot: epoch.org_recovery_slot,
    epochHistoryBlob: epoch.epoch_history_blob,
    createdBy: epoch.created_by,
    createdAt: epoch.created_at.toISOString(),
    rotatedAt: epoch.rotated_at ? epoch.rotated_at.toISOString() : null,
    myWrap,
    memberCount: countRow?.count ?? 0,
  };
}

async function verifyWrapUsersExist(
  tx: Transaction<Tables>,
  wraps: ScopeEpochWrapInput[],
): Promise<Map<string, UserIdentityKey>> {
  const memberIds = wraps.map((w) => w.memberUserId);
  const existingUsers = await tx
    .selectFrom("users")
    .select("id")
    .where("id", "in", memberIds)
    .where("deleted_at", "is", null)
    .execute();
  const userSet = new Set(existingUsers.map((u) => u.id));
  for (const id of memberIds) {
    if (!userSet.has(id)) {
      throw new ApiFailure(404, "not_found", `Member ${id} does not exist.`);
    }
  }

  const keys = await tx
    .selectFrom("user_identity_keys")
    .selectAll()
    .where("user_id", "in", memberIds)
    .execute();
  const keyMap = new Map<string, UserIdentityKey>();
  for (const k of keys) keyMap.set(k.user_id, serializeIdentityKey(k));
  return keyMap;
}

export async function createScopeEpoch(
  db: Kysely<Tables>,
  scopeId: string,
  callerUserId: string,
  actor: string,
  body: ScopeEpochCreate,
  extension?: ServerExtension,
): Promise<ScopeEpoch> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);
  validateUniqueWrapMembers(body.wraps);

  if (scopeId.startsWith("personal:")) {
    for (const wrap of body.wraps) {
      if (wrap.memberUserId !== callerUserId) {
        throw new ApiFailure(
          403,
          "forbidden",
          "Personal scopes may only contain the owning account.",
        );
      }
    }
  }

  return db.transaction().execute(async (tx) => {
    await sql`select pg_advisory_xact_lock(hashtext(${`scope:${scopeId}`}))`.execute(
      tx,
    );

    const latest = await tx
      .selectFrom("scope_epochs")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .orderBy("epoch", "desc")
      .limit(1)
      .executeTakeFirst();

    let ownerUserId = callerUserId;
    let callerRole: "owner" | "member";
    let viaExtension: boolean;
    const wrapMemberIds = body.wraps.map((w) => w.memberUserId);

    if (!latest) {
      const auth = await authorizeScopeAccess(
        tx,
        scopeId,
        callerUserId,
        "bootstrap",
        extension,
        wrapMemberIds,
      );
      callerRole = auth.role;
      viaExtension = auth.viaExtension;
      if (body.epoch !== undefined && body.epoch !== 1) {
        throw new ApiFailure(
          409,
          "conflict",
          `Initial epoch must be 1, got ${body.epoch}.`,
        );
      }
    } else {
      const auth = await authorizeScopeAccess(
        tx,
        scopeId,
        callerUserId,
        "write",
        extension,
        wrapMemberIds,
      );
      callerRole = auth.role;
      viaExtension = auth.viaExtension;
      ownerUserId = latest.owner_user_id;
      const expectedNext = latest.epoch + 1;
      if (body.epoch !== undefined && body.epoch !== expectedNext) {
        throw new ApiFailure(
          409,
          "conflict",
          `Expected next epoch ${expectedNext}, got ${body.epoch}.`,
        );
      }
    }

    const nextEpoch = latest ? latest.epoch + 1 : 1;
    const keyMap = await verifyWrapUsersExist(tx, body.wraps);

    const existingMembers = await tx
      .selectFrom("scope_members")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .execute();
    const memberByUser = new Map(existingMembers.map((m) => [m.user_id, m]));

    if (!viaExtension) {
      for (const wrap of body.wraps) {
        const prior = memberByUser.get(wrap.memberUserId);
        if (prior?.revoked_at !== null && prior !== undefined) {
          if (callerRole !== "owner") {
            throw new ApiFailure(
              403,
              "forbidden",
              "Only the scope owner may re-admit a previously revoked member.",
            );
          }
        }
      }
    }

    const now = new Date();
    if (latest) {
      await tx
        .updateTable("scope_epochs")
        .set({ rotated_at: now, rotate_required: false })
        .where("scope_id", "=", scopeId)
        .where("epoch", "=", latest.epoch)
        .execute();
    }

    await tx
      .insertInto("scope_epochs")
      .values({
        scope_id: scopeId,
        epoch: nextEpoch,
        owner_user_id: ownerUserId,
        share_history: body.shareHistory,
        rotate_required: false,
        org_recovery_slot: body.orgRecoverySlot,
        epoch_history_blob: body.epochHistoryBlob,
        created_by: actor,
      })
      .execute();

    if (!latest) {
      await tx
        .insertInto("scope_members")
        .values({
          scope_id: scopeId,
          user_id: callerUserId,
          role: "owner",
          added_by: actor,
        })
        .onConflict((oc) =>
          oc.columns(["scope_id", "user_id"]).doUpdateSet({
            role: "owner",
            revoked_at: null,
            revoked_by: null,
          }),
        )
        .execute();
    }

    const newlyBound: string[] = [];
    for (const wrap of body.wraps) {
      const prior = memberByUser.get(wrap.memberUserId);
      const isNewOrReAdded = !prior || prior.revoked_at !== null;
      if (wrap.memberUserId !== ownerUserId || !latest) {
        await tx
          .insertInto("scope_members")
          .values({
            scope_id: scopeId,
            user_id: wrap.memberUserId,
            role: wrap.memberUserId === ownerUserId ? "owner" : "member",
            added_by: actor,
          })
          .onConflict((oc) =>
            oc.columns(["scope_id", "user_id"]).doUpdateSet({
              revoked_at: null,
              revoked_by: null,
            }),
          )
          .execute();
      }
      if (isNewOrReAdded) newlyBound.push(wrap.memberUserId);
    }

    await tx
      .insertInto("scope_epoch_wraps")
      .values(
        body.wraps.map((wrap) => ({
          scope_id: scopeId,
          epoch: nextEpoch,
          member_user_id: wrap.memberUserId,
          recipient_key_version: wrap.recipientKeyVersion,
          wrapped_epoch_key: wrap.wrappedEpochKey,
          wrapped_by: actor,
        })),
      )
      .execute();

    for (const memberId of newlyBound) {
      const key = keyMap.get(memberId);
      if (!key) continue;
      await appendTransparencyEntry(tx, {
        scopeId,
        userId: memberId,
        eventType: "bind",
        keyVersion: key.keyVersion,
        ed25519Pub: key.ed25519Pub,
        x25519Pub: key.x25519Pub,
        pqPub: key.pqPub,
        bindingSignature: key.bindingSignature,
        actorUserId: callerUserId,
      });
    }

    const result = await buildScopeEpochResponse(
      tx,
      scopeId,
      nextEpoch,
      callerUserId,
    );
    if (!result) throw new Error("created scope epoch not found");
    return result;
  });
}

export async function getLatestScopeEpoch(
  db: Db,
  scopeId: string,
  callerUserId: string,
  extension?: ServerExtension,
): Promise<ScopeEpoch> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);
  let authorizedByExtension = false;
  if (extension?.cloudStateScope?.authorize) {
    const decision = await extension.cloudStateScope.authorize(db, {
      scopeId,
      userId: callerUserId,
      action: "read",
    });
    if (decision !== null) {
      if (!decision.allowed) {
        throw new ApiFailure(
          403,
          "forbidden",
          decision.reason ??
            "You do not have access to this cloud state scope.",
        );
      }
      authorizedByExtension = true;
    }
  }
  const latest = await db
    .selectFrom("scope_epochs")
    .select("epoch")
    .where("scope_id", "=", scopeId)
    .orderBy("epoch", "desc")
    .limit(1)
    .executeTakeFirst();
  if (!latest) {
    throw new ApiFailure(404, "not_found", "Scope epoch not found.");
  }
  if (!authorizedByExtension) {
    await requireActiveScopeMember(db, scopeId, callerUserId);
  }
  const result = await buildScopeEpochResponse(
    db,
    scopeId,
    latest.epoch,
    callerUserId,
  );
  if (!result) throw new ApiFailure(404, "not_found", "Scope epoch not found.");
  return result;
}

export async function getScopeEpoch(
  db: Db,
  scopeId: string,
  epochNumber: number,
  callerUserId: string,
  extension?: ServerExtension,
): Promise<ScopeEpoch> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);
  let authorizedByExtension = false;
  if (extension?.cloudStateScope?.authorize) {
    const decision = await extension.cloudStateScope.authorize(db, {
      scopeId,
      userId: callerUserId,
      action: "read",
    });
    if (decision !== null) {
      if (!decision.allowed) {
        throw new ApiFailure(
          403,
          "forbidden",
          decision.reason ??
            "You do not have access to this cloud state scope.",
        );
      }
      authorizedByExtension = true;
    }
  }
  const exists = await db
    .selectFrom("scope_epochs")
    .select("epoch")
    .where("scope_id", "=", scopeId)
    .where("epoch", "=", epochNumber)
    .executeTakeFirst();
  if (!exists) {
    throw new ApiFailure(404, "not_found", "Scope epoch not found.");
  }
  if (!authorizedByExtension) {
    await requireActiveScopeMember(db, scopeId, callerUserId);
  }
  const result = await buildScopeEpochResponse(
    db,
    scopeId,
    epochNumber,
    callerUserId,
  );
  if (!result) throw new ApiFailure(404, "not_found", "Scope epoch not found.");
  return result;
}

export async function putScopeEpochWraps(
  db: Kysely<Tables>,
  scopeId: string,
  epochNumber: number,
  callerUserId: string,
  actor: string,
  body: ScopeEpochWrapsPut,
  extension?: ServerExtension,
): Promise<ScopeEpoch> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);
  validateUniqueWrapMembers(body.wraps);

  if (scopeId.startsWith("personal:")) {
    for (const wrap of body.wraps) {
      if (wrap.memberUserId !== callerUserId) {
        throw new ApiFailure(
          403,
          "forbidden",
          "Personal scopes may only contain the owning account.",
        );
      }
    }
  }

  return db.transaction().execute(async (tx) => {
    await sql`select pg_advisory_xact_lock(hashtext(${`scope:${scopeId}`}))`.execute(
      tx,
    );
    const wrapMemberIds = body.wraps.map((w) => w.memberUserId);
    const auth = await authorizeScopeAccess(
      tx,
      scopeId,
      callerUserId,
      "write",
      extension,
      wrapMemberIds,
    );

    const epoch = await tx
      .selectFrom("scope_epochs")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .where("epoch", "=", epochNumber)
      .executeTakeFirst();
    if (!epoch) {
      throw new ApiFailure(404, "not_found", "Scope epoch not found.");
    }

    const keyMap = await verifyWrapUsersExist(tx, body.wraps);
    const existingMembers = await tx
      .selectFrom("scope_members")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .execute();
    const memberByUser = new Map(existingMembers.map((m) => [m.user_id, m]));

    for (const wrap of body.wraps) {
      const prior = memberByUser.get(wrap.memberUserId);
      if (prior && prior.revoked_at !== null && !auth.viaExtension) {
        throw new ApiFailure(
          403,
          "forbidden",
          "Cannot wrap an existing epoch for a revoked member; rotate to a new epoch.",
        );
      }
    }

    const newlyBound: string[] = [];
    for (const wrap of body.wraps) {
      const prior = memberByUser.get(wrap.memberUserId);
      if (!prior) {
        await tx
          .insertInto("scope_members")
          .values({
            scope_id: scopeId,
            user_id: wrap.memberUserId,
            role: "member",
            added_by: actor,
          })
          .execute();
        newlyBound.push(wrap.memberUserId);
      } else if (prior.revoked_at !== null && auth.viaExtension) {
        await tx
          .updateTable("scope_members")
          .set({ revoked_at: null, revoked_by: null })
          .where("scope_id", "=", scopeId)
          .where("user_id", "=", wrap.memberUserId)
          .execute();
        newlyBound.push(wrap.memberUserId);
      }

      await tx
        .insertInto("scope_epoch_wraps")
        .values({
          scope_id: scopeId,
          epoch: epochNumber,
          member_user_id: wrap.memberUserId,
          recipient_key_version: wrap.recipientKeyVersion,
          wrapped_epoch_key: wrap.wrappedEpochKey,
          wrapped_by: actor,
        })
        .onConflict((oc) =>
          oc.columns(["scope_id", "epoch", "member_user_id"]).doUpdateSet({
            recipient_key_version: wrap.recipientKeyVersion,
            wrapped_epoch_key: wrap.wrappedEpochKey,
            wrapped_by: actor,
            revoked_at: null,
          }),
        )
        .execute();
    }

    for (const memberId of newlyBound) {
      const key = keyMap.get(memberId);
      if (!key) continue;
      await appendTransparencyEntry(tx, {
        scopeId,
        userId: memberId,
        eventType: "bind",
        keyVersion: key.keyVersion,
        ed25519Pub: key.ed25519Pub,
        x25519Pub: key.x25519Pub,
        pqPub: key.pqPub,
        bindingSignature: key.bindingSignature,
        actorUserId: callerUserId,
      });
    }

    const result = await buildScopeEpochResponse(
      tx,
      scopeId,
      epochNumber,
      callerUserId,
    );
    if (!result) throw new Error("scope epoch not found after wrap update");
    return result;
  });
}

export async function revokeScopeMember(
  db: Kysely<Tables>,
  scopeId: string,
  callerUserId: string,
  body: ScopeMemberRevoke,
  extension?: ServerExtension,
): Promise<ScopeMemberRevokeResult> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);

  return db.transaction().execute(async (tx) => {
    await sql`select pg_advisory_xact_lock(hashtext(${`scope:${scopeId}`}))`.execute(
      tx,
    );
    const caller = await authorizeScopeAccess(
      tx,
      scopeId,
      callerUserId,
      "manage",
      extension,
    );
    if (caller.role !== "owner") {
      throw new ApiFailure(
        403,
        "forbidden",
        "Only the scope owner may revoke members.",
      );
    }
    if (body.memberUserId === callerUserId) {
      throw new ApiFailure(
        400,
        "bad_request",
        "The scope owner cannot revoke themselves.",
      );
    }

    const latest = await tx
      .selectFrom("scope_epochs")
      .select("epoch")
      .where("scope_id", "=", scopeId)
      .orderBy("epoch", "desc")
      .limit(1)
      .executeTakeFirst();
    if (!latest) {
      throw new ApiFailure(404, "not_found", "Scope not found.");
    }

    const now = new Date();
    const revokedMember = await tx
      .updateTable("scope_members")
      .set({
        revoked_at: now,
        revoked_by: callerUserId,
      })
      .where("scope_id", "=", scopeId)
      .where("user_id", "=", body.memberUserId)
      .where("revoked_at", "is", null)
      .returning("user_id")
      .executeTakeFirst();

    if (!revokedMember) {
      throw new ApiFailure(
        404,
        "not_found",
        "Active member not found in this scope.",
      );
    }

    await tx
      .updateTable("scope_epoch_wraps")
      .set({ revoked_at: now })
      .where("scope_id", "=", scopeId)
      .where("member_user_id", "=", body.memberUserId)
      .where("revoked_at", "is", null)
      .execute();

    await tx
      .updateTable("scope_epochs")
      .set({ rotate_required: true })
      .where("scope_id", "=", scopeId)
      .where("epoch", "=", latest.epoch)
      .execute();

    const memberKey = await tx
      .selectFrom("user_identity_keys")
      .selectAll()
      .where("user_id", "=", body.memberUserId)
      .executeTakeFirst();
    if (memberKey) {
      await appendTransparencyEntry(tx, {
        scopeId,
        userId: body.memberUserId,
        eventType: "revoke",
        keyVersion: memberKey.key_version,
        ed25519Pub: memberKey.ed25519_pub,
        x25519Pub: memberKey.x25519_pub,
        pqPub: memberKey.pq_pub,
        bindingSignature: memberKey.binding_signature,
        actorUserId: callerUserId,
      });
    }

    return {
      scopeId,
      memberUserId: body.memberUserId,
      epoch: latest.epoch,
      rotateRequired: true,
      revokedAt: now.toISOString(),
    };
  });
}

export async function listScopeMembers(
  db: Kysely<Tables>,
  scopeId: string,
  callerUserId: string,
  extension?: ServerExtension,
): Promise<ScopeMemberList> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);

  return db.transaction().execute(async (tx) => {
    await authorizeScopeAccess(tx, scopeId, callerUserId, "read", extension);
    if (extension?.cloudStateScope?.syncScopeMembership) {
      await extension.cloudStateScope.syncScopeMembership(
        tx,
        scopeId,
        callerUserId,
      );
    }

    const fromExtension = extension?.cloudStateScope?.listAuthorizedMembers
      ? await extension.cloudStateScope.listAuthorizedMembers(tx, scopeId)
      : null;

    const baseMembers =
      fromExtension !== null
        ? fromExtension
        : (
            await tx
              .selectFrom("scope_members")
              .select(["user_id", "role"])
              .where("scope_id", "=", scopeId)
              .where("revoked_at", "is", null)
              .orderBy("user_id", "asc")
              .execute()
          ).map((row) => ({ userId: row.user_id, role: row.role }));

    const latest = await tx
      .selectFrom("scope_epochs")
      .select("epoch")
      .where("scope_id", "=", scopeId)
      .orderBy("epoch", "desc")
      .limit(1)
      .executeTakeFirst();

    const userIds = baseMembers.map((m) => m.userId);
    const keyMap = new Map<string, UserIdentityKey>();
    const wrappedUsers = new Set<string>();

    if (userIds.length > 0) {
      const keys = await tx
        .selectFrom("user_identity_keys")
        .selectAll()
        .where("user_id", "in", userIds)
        .execute();
      for (const k of keys) keyMap.set(k.user_id, serializeIdentityKey(k));

      if (latest) {
        const wraps = await tx
          .selectFrom("scope_epoch_wraps")
          .select("member_user_id")
          .where("scope_id", "=", scopeId)
          .where("epoch", "=", latest.epoch)
          .where("revoked_at", "is", null)
          .where("member_user_id", "in", userIds)
          .execute();
        for (const w of wraps) wrappedUsers.add(w.member_user_id);
      }
    }

    const members: ScopeMember[] = [...baseMembers]
      .sort((a, b) => a.userId.localeCompare(b.userId))
      .map((member) => {
        const key = keyMap.get(member.userId);
        return {
          userId: member.userId,
          role: member.role,
          keyVersion: key?.keyVersion ?? null,
          ed25519Pub: key?.ed25519Pub ?? null,
          x25519Pub: key?.x25519Pub ?? null,
          pqPub: key?.pqPub ?? null,
          bindingSignature: key?.bindingSignature ?? null,
          hasCurrentEpochWrap: latest ? wrappedUsers.has(member.userId) : false,
        };
      });

    return {
      scopeId,
      latestEpoch: latest?.epoch ?? null,
      members,
    };
  });
}

export async function getScopeTransparencyLog(
  db: Kysely<Tables>,
  scopeId: string,
  callerUserId: string,
  afterId?: string,
  extension?: ServerExtension,
): Promise<KeyTransparencyLog> {
  assertScopeId(scopeId);
  assertPersonalScopeOwnership(scopeId, callerUserId);
  if (afterId !== undefined && !/^[0-9]{1,18}$/.test(afterId)) {
    throw new ApiFailure(400, "bad_request", "Invalid afterId cursor.");
  }

  return db.transaction().execute(async (tx) => {
    await authorizeScopeAccess(tx, scopeId, callerUserId, "read", extension);
    if (extension?.cloudStateScope?.syncScopeMembership) {
      await extension.cloudStateScope.syncScopeMembership(
        tx,
        scopeId,
        callerUserId,
      );
    }

    let query = tx
      .selectFrom("key_transparency_log")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .orderBy("id", "asc")
      .limit(KT_PAGE_LIMIT);

    if (afterId !== undefined) {
      query = query.where("id", ">", afterId);
    }

    const rows = await query.execute();
    return {
      scopeId,
      entries: rows.map(serializeKtEntry),
    };
  });
}
