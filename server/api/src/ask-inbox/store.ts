import type { DeviceRole } from "@sikemux/protocol";
import {
  ASK_INBOX_ACTIVE_STATUSES,
  ASK_INBOX_DEFAULT_TTL_MS,
  ASK_INBOX_EVENT_TYPE,
  ASK_INBOX_MAX_TTL_MS,
  buildAskInboxAad,
  buildAskInboxAnswerAad,
  isAskInboxId,
  isAskInboxStatus,
  isAskInboxTerminal,
  isValidAskInboxEnvelopeFormat,
  type AskInboxCloseReason,
  type AskInboxConflictDetail,
  type AskInboxCreateRequest,
  type AskInboxEventMeta,
  type AskInboxItem,
  type AskInboxKeySlot,
  type AskInboxKeySlotInput,
  type AskInboxKeysUpsertRequest,
  type AskInboxKeysUpsertResponse,
  type AskInboxListResponse,
  type AskInboxStatus,
  type AskInboxTransitionRequest,
} from "@sikemux/protocol/ask-inbox";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding, type Identity } from "../auth.ts";
import type { Tables } from "../db.ts";
import { appendEvent } from "../events/log.ts";
import type {
  AskInboxAccessInput,
  AskInboxAction,
  ServerExtension,
} from "../extension.ts";
import { ApiFailure, badRequest, forbidden, notFound } from "../http.ts";

type Db = Kysely<Tables> | Transaction<Tables>;

const DEVICE_KEY_RE = /^[0-9a-f]{64}$/;
const ORG_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const DEFAULT_LIST_LIMIT = 50;
const MAX_LIST_LIMIT = 100;
const MAX_KEY_SLOTS_PER_ASK = 128;
const MAX_CURSOR_LENGTH = 512;
const MAX_STATUS_FILTER_LENGTH = 64;
const MAX_SINCE_LENGTH = 64;
const MAX_ORG_ID_LENGTH = 128;

const ALLOWED_EXPIRED_REASONS: ReadonlySet<AskInboxCloseReason> = new Set([
  "ttl_expired",
  "host_revoked",
  "host_stale",
]);

interface AskInboxRow {
  user_id: string;
  ask_id: string;
  origin_host_id: string;
  origin_agent_id: string;
  org_id: string | null;
  version: number;
  status: AskInboxStatus;
  close_reason: AskInboxCloseReason | null;
  snoozed_until: Date | null;
  expires_at: Date;
  ciphertext: string;
  nonce: string;
  aad: string;
  answer_ciphertext: string | null;
  answer_nonce: string | null;
  answer_aad: string | null;
  answered_by_device_id: string | null;
  answered_at: Date | null;
  created_at: Date;
  updated_at: Date;
}

interface AskInboxKeyRow {
  user_id: string;
  ask_id: string;
  recipient_device_id: string;
  recipient_role: DeviceRole;
  envelope_version: number;
  wrapped_dek: string;
  created_at: Date;
  updated_at: Date;
}

export class AskInboxConflictFailure extends Error {
  readonly conflict: AskInboxConflictDetail;

  constructor(message: string, conflict: AskInboxConflictDetail) {
    super(message);
    this.conflict = conflict;
  }
}

export interface AskInboxCaller {
  userId: string;
  via: Identity["via"];
  deviceKey: string | null;
  /** Optional explicit device filter allowed for session callers (must belong to userId). */
  requestedDeviceId?: string | null;
}

export function callerOf(
  identity: Identity,
  requestedDeviceId?: string | null,
): AskInboxCaller {
  return {
    userId: identity.userId,
    via: identity.via,
    deviceKey: identity.deviceKey ?? null,
    requestedDeviceId: requestedDeviceId ?? null,
  };
}

function assertAskId(askId: string): string {
  if (!isAskInboxId(askId)) {
    throw badRequest("Invalid askId format.");
  }
  return askId;
}

function assertDeviceKey(key: string, label: string): string {
  if (!DEVICE_KEY_RE.test(key)) {
    throw badRequest(`Invalid ${label} device key.`);
  }
  return key;
}

function assertOrgId(orgId: string): string {
  if (orgId.length > MAX_ORG_ID_LENGTH || !ORG_ID_RE.test(orgId)) {
    throw badRequest("Invalid orgId format.");
  }
  return orgId;
}

function parseIsoDate(value: string, label: string): Date {
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) {
    throw badRequest(`Invalid ${label} timestamp.`);
  }
  return parsed;
}

function assertCanonicalBodyAad(params: {
  aad: string;
  userId: string;
  orgId: string | null;
  askId: string;
  originHostId: string;
  version: number;
}): void {
  let expected: string;
  try {
    expected = buildAskInboxAad({
      userId: params.userId,
      orgId: params.orgId,
      askId: params.askId,
      originHostId: params.originHostId,
      version: params.version,
    });
  } catch {
    throw badRequest("Invalid metadata for canonical ask AAD.");
  }
  if (params.aad !== expected) {
    throw badRequest(
      "aad must match the canonical ask metadata binding for this user, org, ask, originHostId, and version.",
    );
  }
}

function assertCanonicalAnswerAad(params: {
  answerAad: string;
  userId: string;
  orgId: string | null;
  askId: string;
  originHostId: string;
  version: number;
  answeredByDeviceId: string | null;
}): void {
  let expected: string;
  try {
    expected = buildAskInboxAnswerAad({
      userId: params.userId,
      orgId: params.orgId,
      askId: params.askId,
      originHostId: params.originHostId,
      version: params.version,
      answeredByDeviceId: params.answeredByDeviceId ?? "session",
    });
  } catch {
    throw badRequest("Invalid metadata for canonical answer AAD.");
  }
  if (params.answerAad !== expected) {
    throw badRequest(
      "answerAad must match the canonical answer metadata binding for this user, org, ask, originHostId, version, and responder.",
    );
  }
}

function serializeKeySlot(row: AskInboxKeyRow): AskInboxKeySlot {
  return {
    recipientDeviceId: row.recipient_device_id,
    recipientRole: row.recipient_role,
    envelopeVersion: row.envelope_version,
    wrappedDek: row.wrapped_dek,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

function serializeItem(
  row: AskInboxRow,
  keySlots: AskInboxKeySlot[],
): AskInboxItem {
  return {
    askId: row.ask_id,
    userId: row.user_id,
    originHostId: row.origin_host_id,
    originAgentId: row.origin_agent_id,
    orgId: row.org_id,
    version: row.version,
    status: row.status,
    closeReason: row.close_reason,
    snoozedUntil: row.snoozed_until ? row.snoozed_until.toISOString() : null,
    expiresAt: row.expires_at.toISOString(),
    ciphertext: row.ciphertext,
    nonce: row.nonce,
    aad: row.aad,
    answerCiphertext: row.answer_ciphertext,
    answerNonce: row.answer_nonce,
    answerAad: row.answer_aad,
    keySlots,
    answeredByDeviceId: row.answered_by_device_id,
    answeredAt: row.answered_at ? row.answered_at.toISOString() : null,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

function conflictDetailFrom(
  row: AskInboxRow,
  expectedVersion: number,
): AskInboxConflictDetail {
  return {
    askId: row.ask_id,
    expectedVersion,
    currentVersion: row.version,
    currentStatus: row.status,
    closeReason: row.close_reason,
    answeredByDeviceId: row.answered_by_device_id,
    answeredAt: row.answered_at ? row.answered_at.toISOString() : null,
    updatedAt: row.updated_at.toISOString(),
  };
}

function filterKeySlotsForCaller(
  row: AskInboxRow,
  allSlots: AskInboxKeySlot[],
  caller: AskInboxCaller,
): AskInboxKeySlot[] {
  if (caller.deviceKey !== null) {
    if (caller.via === "host" && caller.deviceKey === row.origin_host_id) {
      return allSlots;
    }
    return allSlots.filter(
      (slot) => slot.recipientDeviceId === caller.deviceKey,
    );
  }
  // Session callers never receive allSlots (even when requesting origin_host_id).
  if (caller.requestedDeviceId) {
    return allSlots.filter(
      (slot) => slot.recipientDeviceId === caller.requestedDeviceId,
    );
  }
  return [];
}

export async function authorizeInboxAccess(
  db: Db,
  extension: ServerExtension | undefined,
  params: AskInboxAccessInput,
): Promise<void> {
  if (!extension?.inboxAccess?.authorize) return;
  const decision = await extension.inboxAccess.authorize(db, params);
  if (!decision.allowed) {
    throw new ApiFailure(
      decision.status ?? 403,
      decision.code ?? "forbidden",
      decision.message ?? "Access to ask inbox denied.",
    );
  }
}

async function emitInboxReceipt(
  trx: Transaction<Tables>,
  row: AskInboxRow,
  actorDeviceId: string | null,
): Promise<void> {
  const meta: AskInboxEventMeta = {
    askVersion: row.version,
    askStatus: row.status,
    originHostId: row.origin_host_id,
    actorDeviceId,
    closeReason: row.close_reason,
  };
  await appendEvent(trx, {
    userId: row.user_id,
    type: ASK_INBOX_EVENT_TYPE,
    subject: row.ask_id,
    meta: meta as unknown as Record<string, unknown>,
  });
}

async function validateAndResolveKeySlots(
  db: Db,
  userId: string,
  slots: readonly AskInboxKeySlotInput[],
): Promise<Map<string, DeviceRole>> {
  const seen = new Set<string>();
  for (const slot of slots) {
    if (seen.has(slot.recipientDeviceId)) {
      throw badRequest(
        `Duplicate recipientDeviceId ${slot.recipientDeviceId} in keySlots.`,
      );
    }
    seen.add(slot.recipientDeviceId);
    if (!isValidAskInboxEnvelopeFormat(slot.wrappedDek, slot.envelopeVersion)) {
      throw badRequest(
        `Invalid wrappedDek envelope format for device ${slot.recipientDeviceId} (version ${slot.envelopeVersion}).`,
      );
    }
  }
  const deviceIds = [...seen];
  const devices = await db
    .selectFrom("devices")
    .select(["key", "role"])
    .where("user_id", "=", userId)
    .where("key", "in", deviceIds)
    .execute();
  const roleByKey = new Map(devices.map((d) => [d.key, d.role]));
  for (const deviceId of deviceIds) {
    if (!roleByKey.has(deviceId)) {
      throw badRequest(
        `Recipient device ${deviceId} is not an active device on this account.`,
      );
    }
  }
  return roleByKey;
}

async function upsertKeySlotsTx(
  trx: Transaction<Tables>,
  userId: string,
  askId: string,
  slots: readonly AskInboxKeySlotInput[],
  roleByKey: Map<string, DeviceRole>,
  options: { allowOverwrite: boolean },
): Promise<{ addedDeviceIds: string[]; updatedDeviceIds: string[] }> {
  const existingRows = await trx
    .selectFrom("ask_inbox_keys")
    .select("recipient_device_id")
    .where("user_id", "=", userId)
    .where("ask_id", "=", askId)
    .execute();
  const existingSet = new Set(existingRows.map((r) => r.recipient_device_id));

  let newSlotCount = 0;
  for (const slot of slots) {
    if (existingSet.has(slot.recipientDeviceId)) {
      if (!options.allowOverwrite) {
        throw forbidden(
          "Only the origin host may overwrite or rotate existing key slots.",
        );
      }
    } else {
      newSlotCount += 1;
    }
  }

  if (existingSet.size + newSlotCount > MAX_KEY_SLOTS_PER_ASK) {
    throw badRequest(
      `An ask cannot exceed ${MAX_KEY_SLOTS_PER_ASK} wrapped DEK slots.`,
    );
  }

  const addedDeviceIds: string[] = [];
  const updatedDeviceIds: string[] = [];

  for (const slot of slots) {
    const role = roleByKey.get(slot.recipientDeviceId);
    if (!role) {
      throw badRequest(
        `Recipient device ${slot.recipientDeviceId} is not an active device on this account.`,
      );
    }
    if (options.allowOverwrite) {
      if (existingSet.has(slot.recipientDeviceId)) {
        updatedDeviceIds.push(slot.recipientDeviceId);
      } else {
        addedDeviceIds.push(slot.recipientDeviceId);
      }
      await trx
        .insertInto("ask_inbox_keys")
        .values({
          user_id: userId,
          ask_id: askId,
          recipient_device_id: slot.recipientDeviceId,
          recipient_role: role,
          envelope_version: slot.envelopeVersion,
          wrapped_dek: slot.wrappedDek,
        })
        .onConflict((oc) =>
          oc.columns(["user_id", "ask_id", "recipient_device_id"]).doUpdateSet({
            recipient_role: role,
            envelope_version: slot.envelopeVersion,
            wrapped_dek: slot.wrappedDek,
            updated_at: sql<Date>`now()`,
          }),
        )
        .execute();
    } else {
      const inserted = await trx
        .insertInto("ask_inbox_keys")
        .values({
          user_id: userId,
          ask_id: askId,
          recipient_device_id: slot.recipientDeviceId,
          recipient_role: role,
          envelope_version: slot.envelopeVersion,
          wrapped_dek: slot.wrappedDek,
        })
        .onConflict((oc) =>
          oc.columns(["user_id", "ask_id", "recipient_device_id"]).doNothing(),
        )
        .returning("recipient_device_id")
        .executeTakeFirst();
      if (!inserted) {
        throw forbidden(
          "Only the origin host may overwrite or rotate existing key slots.",
        );
      }
      addedDeviceIds.push(slot.recipientDeviceId);
    }
  }
  return { addedDeviceIds, updatedDeviceIds };
}

async function loadKeySlotsForAsks(
  db: Db,
  userId: string,
  rows: readonly AskInboxRow[],
  caller: AskInboxCaller,
): Promise<Map<string, AskInboxKeySlot[]>> {
  const byAsk = new Map<string, AskInboxKeySlot[]>();
  if (rows.length === 0) return byAsk;

  if (caller.deviceKey === null && !caller.requestedDeviceId) {
    for (const row of rows) {
      byAsk.set(row.ask_id, []);
    }
    return byAsk;
  }

  const askIds = rows.map((r) => r.ask_id);
  const fullSlotAskIds = new Set<string>();
  const restrictedDeviceId =
    caller.deviceKey !== null
      ? caller.deviceKey
      : (caller.requestedDeviceId ?? null);

  if (caller.via === "host" && caller.deviceKey !== null) {
    for (const row of rows) {
      if (caller.deviceKey === row.origin_host_id) {
        fullSlotAskIds.add(row.ask_id);
      }
    }
  }

  let query = db
    .selectFrom("ask_inbox_keys")
    .selectAll()
    .where("user_id", "=", userId)
    .where("ask_id", "in", askIds);

  if (restrictedDeviceId !== null && fullSlotAskIds.size === 0) {
    query = query.where("recipient_device_id", "=", restrictedDeviceId);
  }

  const slotRows = await query
    .orderBy("created_at", "asc")
    .orderBy("recipient_device_id", "asc")
    .execute();

  for (const slotRow of slotRows) {
    const list = byAsk.get(slotRow.ask_id) ?? [];
    list.push(serializeKeySlot(slotRow));
    byAsk.set(slotRow.ask_id, list);
  }

  for (const row of rows) {
    const all = byAsk.get(row.ask_id) ?? [];
    byAsk.set(row.ask_id, filterKeySlotsForCaller(row, all, caller));
  }
  return byAsk;
}

function validateExpiresAt(
  raw: string | undefined,
  nowMs: number,
  fallback?: Date,
): Date {
  const expiresAt = raw
    ? parseIsoDate(raw, "expiresAt")
    : (fallback ?? new Date(nowMs + ASK_INBOX_DEFAULT_TTL_MS));
  if (expiresAt.getTime() <= nowMs) {
    throw badRequest("expiresAt must be in the future.");
  }
  if (expiresAt.getTime() > nowMs + ASK_INBOX_MAX_TTL_MS) {
    throw badRequest("expiresAt cannot exceed 30 days from now.");
  }
  return expiresAt;
}

export async function createOrUpsertAskInboxItem(
  db: Kysely<Tables>,
  caller: AskInboxCaller,
  body: AskInboxCreateRequest,
  extension?: ServerExtension,
): Promise<{ item: AskInboxItem; created: boolean }> {
  const askId = assertAskId(body.askId);
  const originHostId = assertDeviceKey(body.originHostId, "originHostId");
  const requestedOrgId =
    body.orgId !== undefined ? assertOrgId(body.orgId) : null;

  if (caller.via !== "host" || caller.deviceKey === null) {
    throw forbidden(
      "Only an authenticated host may publish or upsert asks to the inbox.",
    );
  }
  if (caller.deviceKey !== originHostId) {
    throw forbidden("A host may only publish asks under its own originHostId.");
  }

  const status: AskInboxStatus = body.status ?? "open";
  if (status !== "open" && status !== "snoozed") {
    throw badRequest("New asks may only be created as open or snoozed.");
  }

  const nowMs = Date.now();
  const expiresAt = validateExpiresAt(body.expiresAt, nowMs);
  let snoozedUntil: Date | null = null;
  if (status === "snoozed") {
    if (!body.snoozedUntil) {
      throw badRequest("snoozedUntil is required when status is snoozed.");
    }
    snoozedUntil = parseIsoDate(body.snoozedUntil, "snoozedUntil");
    if (snoozedUntil.getTime() <= nowMs) {
      throw badRequest("snoozedUntil must be in the future.");
    }
    if (snoozedUntil.getTime() > expiresAt.getTime()) {
      throw badRequest("snoozedUntil cannot be later than expiresAt.");
    }
  } else if (body.snoozedUntil) {
    throw badRequest("snoozedUntil is only allowed when status is snoozed.");
  }

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, caller.userId);

    const originHost = await trx
      .selectFrom("devices")
      .select("key")
      .where("user_id", "=", caller.userId)
      .where("key", "=", originHostId)
      .where("role", "=", "host")
      .executeTakeFirst();
    if (!originHost) {
      throw forbidden("originHostId is not an active host on this account.");
    }

    if (body.expectedVersion !== undefined) {
      const current = await trx
        .selectFrom("ask_inbox")
        .selectAll()
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .executeTakeFirst();
      if (!current) {
        throw notFound("Ask not found.");
      }
      if (current.origin_host_id !== originHostId) {
        throw forbidden("Only the origin host may overwrite an existing ask.");
      }
      if (requestedOrgId !== current.org_id) {
        throw forbidden("Cannot change orgId of an existing ask.");
      }

      await authorizeInboxAccess(trx, extension, {
        userId: caller.userId,
        deviceKey: caller.deviceKey,
        via: caller.via,
        action: "edit",
        askId,
        originHostId: current.origin_host_id,
        orgId: current.org_id,
        recipientDeviceIds: body.keySlots.map((s) => s.recipientDeviceId),
      });

      assertCanonicalBodyAad({
        aad: body.aad,
        userId: caller.userId,
        orgId: current.org_id,
        askId,
        originHostId: current.origin_host_id,
        version: body.expectedVersion + 1,
      });

      const roleByKey = await validateAndResolveKeySlots(
        trx,
        caller.userId,
        body.keySlots,
      );

      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          origin_agent_id: body.originAgentId,
          version: sql<number>`version + 1`,
          status,
          close_reason: null,
          snoozed_until: snoozedUntil,
          expires_at: expiresAt,
          ciphertext: body.ciphertext,
          nonce: body.nonce,
          aad: body.aad,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .where("origin_host_id", "=", originHostId)
        .where("version", "=", body.expectedVersion)
        .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
        .returningAll()
        .executeTakeFirst();

      if (!updated) {
        const latest = await trx
          .selectFrom("ask_inbox")
          .selectAll()
          .where("user_id", "=", caller.userId)
          .where("ask_id", "=", askId)
          .executeTakeFirst();
        if (!latest) {
          throw notFound("Ask not found.");
        }
        throw new AskInboxConflictFailure(
          `Ask version conflict: expected version ${body.expectedVersion}, current version is ${latest.version} (${latest.status}).`,
          conflictDetailFrom(latest, body.expectedVersion),
        );
      }

      await upsertKeySlotsTx(
        trx,
        caller.userId,
        askId,
        body.keySlots,
        roleByKey,
        { allowOverwrite: true },
      );
      await emitInboxReceipt(trx, updated, caller.deviceKey);
      const slotsMap = await loadKeySlotsForAsks(
        trx,
        caller.userId,
        [updated],
        caller,
      );
      return {
        item: serializeItem(updated, slotsMap.get(updated.ask_id) ?? []),
        created: false,
      };
    }

    await authorizeInboxAccess(trx, extension, {
      userId: caller.userId,
      deviceKey: caller.deviceKey,
      via: caller.via,
      action: "create",
      askId,
      originHostId,
      orgId: requestedOrgId,
      recipientDeviceIds: body.keySlots.map((s) => s.recipientDeviceId),
    });

    assertCanonicalBodyAad({
      aad: body.aad,
      userId: caller.userId,
      orgId: requestedOrgId,
      askId,
      originHostId,
      version: 1,
    });

    const roleByKey = await validateAndResolveKeySlots(
      trx,
      caller.userId,
      body.keySlots,
    );

    const inserted = await trx
      .insertInto("ask_inbox")
      .values({
        user_id: caller.userId,
        ask_id: askId,
        origin_host_id: originHostId,
        origin_agent_id: body.originAgentId,
        org_id: requestedOrgId,
        version: 1,
        status,
        close_reason: null,
        snoozed_until: snoozedUntil,
        expires_at: expiresAt,
        ciphertext: body.ciphertext,
        nonce: body.nonce,
        aad: body.aad,
      })
      .onConflict((oc) => oc.columns(["user_id", "ask_id"]).doNothing())
      .returningAll()
      .executeTakeFirst();

    if (!inserted) {
      const current = await trx
        .selectFrom("ask_inbox")
        .selectAll()
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .executeTakeFirst();
      if (!current) {
        throw new AskInboxConflictFailure(
          `Ask ${askId} could not be created due to a concurrent change.`,
          {
            askId,
            expectedVersion: 0,
            currentVersion: 1,
            currentStatus: "open",
            closeReason: null,
            answeredByDeviceId: null,
            answeredAt: null,
            updatedAt: new Date(nowMs).toISOString(),
          },
        );
      }
      if (current.origin_host_id !== originHostId) {
        throw forbidden("Ask is owned by another host on this account.");
      }
      throw new AskInboxConflictFailure(
        `Ask ${askId} already exists at version ${current.version} (${current.status}).`,
        conflictDetailFrom(current, 0),
      );
    }

    await upsertKeySlotsTx(
      trx,
      caller.userId,
      askId,
      body.keySlots,
      roleByKey,
      { allowOverwrite: true },
    );
    await emitInboxReceipt(trx, inserted, caller.deviceKey);
    const slotsMap = await loadKeySlotsForAsks(
      trx,
      caller.userId,
      [inserted],
      caller,
    );
    return {
      item: serializeItem(inserted, slotsMap.get(inserted.ask_id) ?? []),
      created: true,
    };
  });
}

interface DecodedCursor {
  updatedAt: Date;
  askId: string;
}

function encodeCursor(updatedAt: Date, askId: string): string {
  return Buffer.from(
    JSON.stringify({ updatedAt: updatedAt.toISOString(), askId }),
    "utf8",
  ).toString("base64url");
}

function decodeCursor(raw: string): DecodedCursor {
  if (raw.length === 0 || raw.length > MAX_CURSOR_LENGTH) {
    throw badRequest("Invalid pagination cursor.");
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(Buffer.from(raw, "base64url").toString("utf8"));
  } catch {
    throw badRequest("Invalid pagination cursor.");
  }
  if (
    typeof parsed !== "object" ||
    parsed === null ||
    typeof (parsed as { updatedAt?: unknown }).updatedAt !== "string" ||
    typeof (parsed as { askId?: unknown }).askId !== "string"
  ) {
    throw badRequest("Invalid pagination cursor.");
  }
  const updatedAt = parseIsoDate(
    (parsed as { updatedAt: string }).updatedAt,
    "cursor.updatedAt",
  );
  const askId = assertAskId((parsed as { askId: string }).askId);
  return { updatedAt, askId };
}

function parseStatusFilter(
  raw: string | undefined,
  hasSince: boolean,
): AskInboxStatus[] | null {
  if (raw === undefined) {
    return hasSince ? null : [...ASK_INBOX_ACTIVE_STATUSES];
  }
  if (raw.length === 0 || raw.length > MAX_STATUS_FILTER_LENGTH) {
    throw badRequest("Invalid status filter.");
  }
  if (raw === "active") return [...ASK_INBOX_ACTIVE_STATUSES];
  if (raw === "all") return null;
  const parts = raw
    .split(",")
    .map((p) => p.trim())
    .filter(Boolean);
  if (parts.length === 0) {
    throw badRequest("status filter cannot be empty.");
  }
  const statuses: AskInboxStatus[] = [];
  for (const part of parts) {
    if (!isAskInboxStatus(part)) {
      throw badRequest(`Invalid status filter value '${part}'.`);
    }
    statuses.push(part);
  }
  return [...new Set(statuses)];
}

export interface ListAskInboxParams {
  status?: string;
  since?: string;
  cursor?: string;
  originHostId?: string;
  orgId?: string;
  limit?: string;
}

async function verifyRequestedDeviceOwnership(
  db: Db,
  caller: AskInboxCaller,
): Promise<string | null> {
  if (!caller.requestedDeviceId || caller.deviceKey !== null) return null;
  const requestedDeviceId = assertDeviceKey(
    caller.requestedDeviceId,
    "deviceId",
  );
  const owned = await db
    .selectFrom("devices")
    .select("key")
    .where("user_id", "=", caller.userId)
    .where("key", "=", requestedDeviceId)
    .executeTakeFirst();
  if (!owned) {
    throw forbidden("Requested deviceId does not belong to this account.");
  }
  return requestedDeviceId;
}

export async function listAskInboxItems(
  db: Kysely<Tables>,
  caller: AskInboxCaller,
  params: ListAskInboxParams,
  extension?: ServerExtension,
): Promise<AskInboxListResponse> {
  const requestedDeviceId = await verifyRequestedDeviceOwnership(db, caller);

  let since: Date | null = null;
  if (params.since !== undefined) {
    if (params.since.length === 0 || params.since.length > MAX_SINCE_LENGTH) {
      throw badRequest("Invalid since timestamp.");
    }
    since = parseIsoDate(params.since, "since");
  }
  const cursor =
    params.cursor !== undefined ? decodeCursor(params.cursor) : null;
  const statuses = parseStatusFilter(params.status, since !== null);
  const originHostId =
    params.originHostId !== undefined
      ? assertDeviceKey(params.originHostId, "originHostId")
      : null;
  const orgId = params.orgId !== undefined ? assertOrgId(params.orgId) : null;

  let limit = DEFAULT_LIST_LIMIT;
  if (params.limit !== undefined) {
    if (!/^[1-9][0-9]*$/.test(params.limit)) {
      throw badRequest("limit must be an integer between 1 and 100.");
    }
    limit = Number(params.limit);
    if (!Number.isSafeInteger(limit) || limit < 1 || limit > MAX_LIST_LIMIT) {
      throw badRequest("limit must be between 1 and 100.");
    }
  }

  await authorizeInboxAccess(db, extension, {
    userId: caller.userId,
    deviceKey: caller.deviceKey,
    via: caller.via,
    action: "read",
    ...(originHostId ? { originHostId } : {}),
    orgId,
    ...(requestedDeviceId !== null ? { requestedDeviceId } : {}),
  });

  let query = db
    .selectFrom("ask_inbox")
    .selectAll()
    .where("user_id", "=", caller.userId);

  if (statuses) {
    query = query.where("status", "in", statuses);
  }
  if (since) {
    query = query.where("updated_at", ">=", since);
  }
  if (originHostId) {
    query = query.where("origin_host_id", "=", originHostId);
  }
  if (orgId) {
    query = query.where("org_id", "=", orgId);
  }
  if (cursor) {
    query = query.where((eb) =>
      eb.or([
        eb("updated_at", "<", cursor.updatedAt),
        eb.and([
          eb("updated_at", "=", cursor.updatedAt),
          eb("ask_id", "<", cursor.askId),
        ]),
      ]),
    );
  }

  const rows = await query
    .orderBy("updated_at", "desc")
    .orderBy("ask_id", "desc")
    .limit(limit + 1)
    .execute();

  const hasMore = rows.length > limit;
  const pageRows = hasMore ? rows.slice(0, limit) : rows;

  // Evaluate per-(orgId, originHostId) standing on every page row, including orgId === null.
  let permittedRows = pageRows;
  if (extension?.inboxAccess?.authorize) {
    const scopeAllowed = new Map<string, boolean>();
    const filtered: AskInboxRow[] = [];
    for (const row of pageRows) {
      const cacheKey = `${row.org_id ?? ""}\0${row.origin_host_id}`;
      let ok = scopeAllowed.get(cacheKey);
      if (ok === undefined) {
        const decision = await extension.inboxAccess.authorize(db, {
          userId: caller.userId,
          deviceKey: caller.deviceKey,
          via: caller.via,
          action: "read",
          askId: row.ask_id,
          originHostId: row.origin_host_id,
          orgId: row.org_id,
          ...(requestedDeviceId !== null ? { requestedDeviceId } : {}),
        });
        ok = decision.allowed;
        scopeAllowed.set(cacheKey, ok);
      }
      if (ok) filtered.push(row);
    }
    permittedRows = filtered;
  }

  const slotsMap = await loadKeySlotsForAsks(
    db,
    caller.userId,
    permittedRows,
    caller,
  );
  const items = permittedRows.map((row) =>
    serializeItem(row, slotsMap.get(row.ask_id) ?? []),
  );
  const lastRow = pageRows.at(-1);
  return {
    items,
    nextCursor:
      hasMore && lastRow
        ? encodeCursor(lastRow.updated_at, lastRow.ask_id)
        : null,
    serverTime: new Date().toISOString(),
  };
}

export async function getAskInboxItem(
  db: Kysely<Tables>,
  caller: AskInboxCaller,
  rawAskId: string,
  extension?: ServerExtension,
): Promise<AskInboxItem> {
  const askId = assertAskId(rawAskId);
  const requestedDeviceId = await verifyRequestedDeviceOwnership(db, caller);

  const row = await db
    .selectFrom("ask_inbox")
    .selectAll()
    .where("user_id", "=", caller.userId)
    .where("ask_id", "=", askId)
    .executeTakeFirst();
  if (!row) {
    throw notFound("Ask not found.");
  }

  await authorizeInboxAccess(db, extension, {
    userId: caller.userId,
    deviceKey: caller.deviceKey,
    via: caller.via,
    action: "read",
    askId,
    originHostId: row.origin_host_id,
    orgId: row.org_id,
    ...(requestedDeviceId !== null ? { requestedDeviceId } : {}),
  });

  const slotsMap = await loadKeySlotsForAsks(db, caller.userId, [row], caller);
  return serializeItem(row, slotsMap.get(row.ask_id) ?? []);
}

export async function upsertAskInboxKeys(
  db: Kysely<Tables>,
  caller: AskInboxCaller,
  rawAskId: string,
  body: AskInboxKeysUpsertRequest,
  extension?: ServerExtension,
): Promise<AskInboxKeysUpsertResponse> {
  const askId = assertAskId(rawAskId);
  if (caller.via === "session" || caller.deviceKey === null) {
    throw forbidden(
      "Only an authenticated host or paired device may add key slots.",
    );
  }
  const callerDeviceKey = caller.deviceKey;

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, caller.userId);

    const row = await trx
      .selectFrom("ask_inbox")
      .selectAll()
      .where("user_id", "=", caller.userId)
      .where("ask_id", "=", askId)
      .forUpdate()
      .executeTakeFirst();
    if (!row) {
      throw notFound("Ask not found.");
    }

    const isOriginHost =
      caller.via === "host" && callerDeviceKey === row.origin_host_id;

    if (!isOriginHost) {
      const ownSlot = await trx
        .selectFrom("ask_inbox_keys")
        .select("recipient_device_id")
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .where("recipient_device_id", "=", callerDeviceKey)
        .executeTakeFirst();
      if (!ownSlot) {
        throw forbidden(
          "Only the origin host or a device holding an existing key slot may add key slots.",
        );
      }
    }

    await authorizeInboxAccess(trx, extension, {
      userId: caller.userId,
      deviceKey: callerDeviceKey,
      via: caller.via,
      action: "add_keys",
      askId,
      originHostId: row.origin_host_id,
      orgId: row.org_id,
      recipientDeviceIds: body.keySlots.map((s) => s.recipientDeviceId),
    });

    const roleByKey = await validateAndResolveKeySlots(
      trx,
      caller.userId,
      body.keySlots,
    );
    const { addedDeviceIds, updatedDeviceIds } = await upsertKeySlotsTx(
      trx,
      caller.userId,
      askId,
      body.keySlots,
      roleByKey,
      { allowOverwrite: isOriginHost },
    );

    const touched = await trx
      .updateTable("ask_inbox")
      .set({ updated_at: sql<Date>`now()` })
      .where("user_id", "=", caller.userId)
      .where("ask_id", "=", askId)
      .returningAll()
      .executeTakeFirstOrThrow();

    await emitInboxReceipt(trx, touched, callerDeviceKey);

    const slotsMap = await loadKeySlotsForAsks(
      trx,
      caller.userId,
      [touched],
      caller,
    );
    return {
      askId: touched.ask_id,
      version: touched.version,
      addedDeviceIds,
      updatedDeviceIds,
      keySlots: slotsMap.get(touched.ask_id) ?? [],
    };
  });
}

function resolveTransitionActions(
  body: AskInboxTransitionRequest,
  hasCiphertextUpdate: boolean,
): AskInboxAction[] {
  const hasMetaEdit =
    hasCiphertextUpdate ||
    body.expiresAt !== undefined ||
    body.keySlots !== undefined;
  const hasLifecycleChange =
    body.status !== undefined || body.snoozedUntil !== undefined;

  if (!hasMetaEdit && !hasLifecycleChange) {
    throw badRequest("PATCH must specify a state transition or edit.");
  }

  if (hasMetaEdit && hasLifecycleChange) {
    throw badRequest(
      "Cannot combine ciphertext, expiry, or key slot edits with lifecycle status transitions.",
    );
  }

  if (
    body.status !== undefined &&
    body.status !== "snoozed" &&
    body.snoozedUntil !== undefined
  ) {
    throw badRequest("snoozedUntil is only allowed when status is snoozed.");
  }

  if (body.status === "answered") return ["answer"];
  if (body.status === "withdrawn" || body.status === "expired") {
    return ["withdraw"];
  }
  if (body.status === "open") return ["unsnooze"];
  if (body.status === "snoozed" || body.snoozedUntil !== undefined) {
    return ["snooze"];
  }

  const actions: AskInboxAction[] = [];
  if (hasCiphertextUpdate || body.expiresAt !== undefined) {
    actions.push("edit");
  }
  if (body.keySlots !== undefined) {
    actions.push("add_keys");
  }
  return actions;
}

function resolveCloseReason(
  nextStatus: AskInboxStatus,
  requested: AskInboxCloseReason | undefined,
): AskInboxCloseReason | null {
  if (nextStatus === "answered") {
    if (requested !== undefined && requested !== "user_answered") {
      throw badRequest(
        "answered asks only permit closeReason 'user_answered'.",
      );
    }
    return "user_answered";
  }
  if (nextStatus === "withdrawn") {
    if (requested !== undefined && requested !== "user_withdrawn") {
      throw badRequest(
        "withdrawn asks only permit closeReason 'user_withdrawn'.",
      );
    }
    return "user_withdrawn";
  }
  if (nextStatus === "expired") {
    if (requested !== undefined && !ALLOWED_EXPIRED_REASONS.has(requested)) {
      throw badRequest(
        "expired asks only permit closeReason 'ttl_expired', 'host_revoked', or 'host_stale'.",
      );
    }
    return requested ?? "ttl_expired";
  }
  if (requested !== undefined) {
    throw badRequest("closeReason is only allowed on terminal statuses.");
  }
  return null;
}

type TransitionTxOutcome =
  | { kind: "ok"; item: AskInboxItem }
  | { kind: "conflict"; message: string; detail: AskInboxConflictDetail };

export async function transitionAskInboxItem(
  db: Kysely<Tables>,
  caller: AskInboxCaller,
  rawAskId: string,
  body: AskInboxTransitionRequest,
  extension?: ServerExtension,
): Promise<AskInboxItem> {
  const askId = assertAskId(rawAskId);

  const hasCiphertextUpdate =
    body.ciphertext !== undefined ||
    body.nonce !== undefined ||
    body.aad !== undefined;
  if (hasCiphertextUpdate && (!body.ciphertext || !body.nonce || !body.aad)) {
    throw badRequest("ciphertext, nonce, and aad must be provided together.");
  }

  const hasAnswerPayload =
    body.answerCiphertext !== undefined ||
    body.answerNonce !== undefined ||
    body.answerAad !== undefined;
  if (
    hasAnswerPayload &&
    (!body.answerCiphertext || !body.answerNonce || !body.answerAad)
  ) {
    throw badRequest(
      "answerCiphertext, answerNonce, and answerAad must be provided together.",
    );
  }

  const outcome = await db
    .transaction()
    .execute(async (trx): Promise<TransitionTxOutcome> => {
      await holdStanding(trx, caller.userId);

      const current = await trx
        .selectFrom("ask_inbox")
        .selectAll()
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .executeTakeFirst();
      if (!current) {
        throw notFound("Ask not found.");
      }

      const isOriginHost =
        caller.via === "host" && caller.deviceKey === current.origin_host_id;

      const actions = resolveTransitionActions(body, hasCiphertextUpdate);

      for (const action of actions) {
        await authorizeInboxAccess(trx, extension, {
          userId: caller.userId,
          deviceKey: caller.deviceKey,
          via: caller.via,
          action,
          askId,
          originHostId: current.origin_host_id,
          orgId: current.org_id,
          ...(body.keySlots
            ? {
                recipientDeviceIds: body.keySlots.map(
                  (s) => s.recipientDeviceId,
                ),
              }
            : {}),
        });
      }

      const requiresOriginHost =
        hasCiphertextUpdate ||
        body.expiresAt !== undefined ||
        body.keySlots !== undefined ||
        body.status === "withdrawn" ||
        body.status === "expired";

      if (requiresOriginHost && !isOriginHost) {
        throw forbidden(
          "Only the authenticated origin host may edit, withdraw, expire, or replace key slots on an ask.",
        );
      }

      if (
        isAskInboxTerminal(current.status) ||
        current.version !== body.expectedVersion
      ) {
        return {
          kind: "conflict",
          message: `Ask version conflict: expected version ${body.expectedVersion}, current version is ${current.version} (${current.status}).`,
          detail: conflictDetailFrom(current, body.expectedVersion),
        };
      }

      if (body.status === "open" && current.status === "open") {
        throw badRequest("Ask is already open.");
      }
      if (
        body.snoozedUntil !== undefined &&
        body.status === undefined &&
        current.status === "open"
      ) {
        throw badRequest(
          "snoozedUntil is only allowed when status is snoozed.",
        );
      }

      const nextStatus: AskInboxStatus = body.status ?? current.status;

      const nowMs = Date.now();
      const nextCloseReason = resolveCloseReason(nextStatus, body.closeReason);

      const nextExpiresAt =
        body.expiresAt !== undefined
          ? validateExpiresAt(body.expiresAt, nowMs)
          : current.expires_at;

      const isAlreadyExpired = nextExpiresAt.getTime() <= nowMs;
      if (
        isAlreadyExpired &&
        nextStatus !== "withdrawn" &&
        nextStatus !== "expired"
      ) {
        // Atomically record expiry so all devices converge and return 409 Conflict instead of 400.
        const expired = await trx
          .updateTable("ask_inbox")
          .set({
            version: sql<number>`version + 1`,
            status: "expired",
            close_reason: "ttl_expired",
            snoozed_until: null,
            updated_at: sql<Date>`now()`,
          })
          .where("user_id", "=", caller.userId)
          .where("ask_id", "=", askId)
          .where("version", "=", body.expectedVersion)
          .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
          .returningAll()
          .executeTakeFirst();

        const authoritative =
          expired ??
          (await trx
            .selectFrom("ask_inbox")
            .selectAll()
            .where("user_id", "=", caller.userId)
            .where("ask_id", "=", askId)
            .executeTakeFirst());

        if (expired) {
          await emitInboxReceipt(trx, expired, null);
        }
        if (!authoritative) {
          throw notFound("Ask not found.");
        }
        return {
          kind: "conflict",
          message: `Ask ${askId} has expired (version ${authoritative.version}).`,
          detail: conflictDetailFrom(authoritative, body.expectedVersion),
        };
      }

      if (hasCiphertextUpdate && body.aad) {
        assertCanonicalBodyAad({
          aad: body.aad,
          userId: caller.userId,
          orgId: current.org_id,
          askId,
          originHostId: current.origin_host_id,
          version: body.expectedVersion + 1,
        });
      }

      let nextSnoozedUntil: Date | null = null;
      if (nextStatus === "snoozed") {
        if (!body.snoozedUntil && !current.snoozed_until) {
          throw badRequest(
            "snoozedUntil is required when transitioning to snoozed.",
          );
        }
        nextSnoozedUntil = body.snoozedUntil
          ? parseIsoDate(body.snoozedUntil, "snoozedUntil")
          : current.snoozed_until;
        if (nextSnoozedUntil && nextSnoozedUntil.getTime() <= nowMs) {
          throw badRequest("snoozedUntil must be in the future.");
        }
        if (
          nextSnoozedUntil &&
          nextSnoozedUntil.getTime() > nextExpiresAt.getTime()
        ) {
          throw badRequest("snoozedUntil cannot be later than expiresAt.");
        }
      } else if (body.snoozedUntil !== undefined) {
        throw badRequest(
          "snoozedUntil is only allowed when transitioning to snoozed.",
        );
      }

      let nextAnswerCiphertext = current.answer_ciphertext;
      let nextAnswerNonce = current.answer_nonce;
      let nextAnswerAad = current.answer_aad;
      let nextAnsweredByDeviceId = current.answered_by_device_id;
      let nextAnsweredAt = current.answered_at;

      if (nextStatus === "answered") {
        if (!body.answerCiphertext || !body.answerNonce || !body.answerAad) {
          throw badRequest(
            "Answering an ask requires answerCiphertext, answerNonce, and answerAad.",
          );
        }
        if (caller.via === "session" || caller.deviceKey === null) {
          if (body.answeredByDeviceId !== undefined) {
            throw forbidden(
              "Session callers cannot specify answeredByDeviceId.",
            );
          }
        } else if (
          body.answeredByDeviceId !== undefined &&
          body.answeredByDeviceId !== caller.deviceKey
        ) {
          throw forbidden(
            "answeredByDeviceId must match the authenticated device key.",
          );
        }

        const resolvedAnsweredBy =
          caller.via === "session" ? null : caller.deviceKey;

        assertCanonicalAnswerAad({
          answerAad: body.answerAad,
          userId: caller.userId,
          orgId: current.org_id,
          askId,
          originHostId: current.origin_host_id,
          version: body.expectedVersion + 1,
          answeredByDeviceId: resolvedAnsweredBy,
        });

        nextAnswerCiphertext = body.answerCiphertext;
        nextAnswerNonce = body.answerNonce;
        nextAnswerAad = body.answerAad;
        nextAnsweredByDeviceId = resolvedAnsweredBy;
        nextAnsweredAt = new Date(nowMs);
      } else if (hasAnswerPayload) {
        throw badRequest(
          "Encrypted answer fields are only allowed when transitioning to answered.",
        );
      }

      let roleByKey: Map<string, DeviceRole> | null = null;
      if (body.keySlots) {
        roleByKey = await validateAndResolveKeySlots(
          trx,
          caller.userId,
          body.keySlots,
        );
      }

      // Strict atomic Postgres CAS guard on (user_id, ask_id, version, active status).
      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          version: sql<number>`version + 1`,
          status: nextStatus,
          close_reason: nextCloseReason,
          snoozed_until: nextSnoozedUntil,
          expires_at: nextExpiresAt,
          ciphertext: body.ciphertext ?? current.ciphertext,
          nonce: body.nonce ?? current.nonce,
          aad: body.aad ?? current.aad,
          answer_ciphertext: nextAnswerCiphertext,
          answer_nonce: nextAnswerNonce,
          answer_aad: nextAnswerAad,
          answered_by_device_id: nextAnsweredByDeviceId,
          answered_at: nextAnsweredAt,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", caller.userId)
        .where("ask_id", "=", askId)
        .where("version", "=", body.expectedVersion)
        .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
        .returningAll()
        .executeTakeFirst();

      if (!updated) {
        const latest = await trx
          .selectFrom("ask_inbox")
          .selectAll()
          .where("user_id", "=", caller.userId)
          .where("ask_id", "=", askId)
          .executeTakeFirst();
        if (!latest) {
          throw notFound("Ask not found.");
        }
        return {
          kind: "conflict",
          message: `Ask version conflict: expected version ${body.expectedVersion}, current version is ${latest.version} (${latest.status}).`,
          detail: conflictDetailFrom(latest, body.expectedVersion),
        };
      }

      if (body.keySlots && roleByKey) {
        await upsertKeySlotsTx(
          trx,
          caller.userId,
          askId,
          body.keySlots,
          roleByKey,
          { allowOverwrite: true },
        );
      }

      await emitInboxReceipt(trx, updated, caller.deviceKey);

      const slotsMap = await loadKeySlotsForAsks(
        trx,
        caller.userId,
        [updated],
        caller,
      );
      return {
        kind: "ok",
        item: serializeItem(updated, slotsMap.get(updated.ask_id) ?? []),
      };
    });

  if (outcome.kind === "conflict") {
    throw new AskInboxConflictFailure(outcome.message, outcome.detail);
  }
  return outcome.item;
}
