import {
  WORK_LEDGER_ACTIVE_STATUSES,
  WORK_LEDGER_EVENT_TYPE,
  buildWorkEventAad,
  buildWorkItemAad,
  isWorkLedgerEventId,
  isWorkLedgerId,
  isWorkLedgerStatus,
  type WorkLedgerConflictDetail,
  type WorkLedgerEvent,
  type WorkLedgerEventAppendRequest,
  type WorkLedgerEventAppendResponse,
  type WorkLedgerEventKind,
  type WorkLedgerEventListResponse,
  type WorkLedgerEventMeta,
  type WorkLedgerItem,
  type WorkLedgerItemCreateRequest,
  type WorkLedgerItemListResponse,
  type WorkLedgerItemUpdateRequest,
  type WorkLedgerStatus,
} from "@sikemux/protocol/work-ledger";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding, type Identity } from "../auth.ts";
import { assertScopeId, authorizeScopeAccess } from "../cloud-state/store.ts";
import type { Tables } from "../db.ts";
import { appendEvents } from "../events/log.ts";
import type { ServerExtension } from "../extension.ts";
import { ApiFailure, badRequest, forbidden, notFound } from "../http.ts";

type Db = Kysely<Tables> | Transaction<Tables>;

const DEFAULT_LIST_LIMIT = 50;
const MAX_LIST_LIMIT = 100;
const MAX_CURSOR_LENGTH = 512;
const MAX_STATUS_FILTER_LENGTH = 64;
const MAX_SINCE_LENGTH = 64;
const MAX_USER_ID_LENGTH = 128;

interface WorkItemRow {
  work_id: string;
  scope_id: string;
  epoch: number;
  version: number;
  status: WorkLedgerStatus;
  creator_user_id: string;
  owner_user_id: string | null;
  requester_user_id: string | null;
  updated_by_user_id: string;
  updated_by_device_id: string | null;
  ciphertext: string;
  nonce: string;
  aad: string;
  latest_event_seq: number;
  created_at: Date;
  updated_at: Date;
}

interface WorkEventRow {
  work_id: string;
  seq: number;
  event_id: string;
  scope_id: string;
  epoch: number;
  kind: WorkLedgerEventKind;
  actor_user_id: string;
  actor_device_id: string | null;
  ciphertext: string;
  nonce: string;
  aad: string;
  created_at: Date;
}

export class WorkLedgerConflictFailure extends Error {
  readonly conflict: WorkLedgerConflictDetail;

  constructor(message: string, conflict: WorkLedgerConflictDetail) {
    super(message);
    this.conflict = conflict;
  }
}

export interface WorkLedgerCaller {
  userId: string;
  via: Identity["via"];
  deviceKey: string | null;
}

export function callerOf(identity: Identity): WorkLedgerCaller {
  return {
    userId: identity.userId,
    via: identity.via,
    deviceKey: identity.deviceKey ?? null,
  };
}

export function formatWorkItemEtag(item: {
  workId: string;
  version: number;
}): string {
  return `"wl:${item.workId}:${item.version}"`;
}

export function parseIfMatchVersion(
  header: string | undefined,
  workId: string,
): number | null {
  if (header === undefined) return null;
  const trimmed = header.trim();
  if (trimmed === "" || trimmed === "*") return null;
  const unwrapped = trimmed.startsWith("W/")
    ? trimmed.slice(2).trim()
    : trimmed;
  const unquoted =
    unwrapped.startsWith('"') && unwrapped.endsWith('"')
      ? unwrapped.slice(1, -1)
      : unwrapped;
  const expectedPrefix = `wl:${workId}:`;
  const rawVersion = unquoted.startsWith(expectedPrefix)
    ? unquoted.slice(expectedPrefix.length)
    : unquoted;
  if (!/^[1-9][0-9]{0,9}$/.test(rawVersion)) {
    throw badRequest("Invalid If-Match ETag for work item.");
  }
  const parsed = Number(rawVersion);
  if (!Number.isSafeInteger(parsed) || parsed < 1) {
    throw badRequest("Invalid If-Match version for work item.");
  }
  return parsed;
}

const MIN_CREATE_WORK_ID_LENGTH = 16;

function assertWorkId(workId: string): string {
  if (!isWorkLedgerId(workId)) {
    throw badRequest("Invalid workId format.");
  }
  return workId;
}

function assertCreateWorkId(workId: string): string {
  assertWorkId(workId);
  if (workId.length < MIN_CREATE_WORK_ID_LENGTH) {
    throw badRequest(
      `workId must be at least ${MIN_CREATE_WORK_ID_LENGTH} characters (use a high-entropy ID such as UUIDv7).`,
    );
  }
  return workId;
}

function assertEventId(eventId: string): string {
  if (!isWorkLedgerEventId(eventId)) {
    throw badRequest("Invalid eventId format.");
  }
  return eventId;
}

function assertUserIdFilter(value: string, label: string): string {
  if (value.length === 0 || value.length > MAX_USER_ID_LENGTH) {
    throw badRequest(`Invalid ${label} parameter.`);
  }
  return value;
}

function parseIsoDate(value: string, label: string): Date {
  if (value.length > MAX_SINCE_LENGTH) {
    throw badRequest(`Invalid ${label} timestamp.`);
  }
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) {
    throw badRequest(`Invalid ${label} timestamp.`);
  }
  return parsed;
}

function parseLimit(raw: string | undefined): number {
  if (raw === undefined || raw === "") return DEFAULT_LIST_LIMIT;
  if (!/^[1-9][0-9]{0,2}$/.test(raw)) {
    throw badRequest("limit must be an integer between 1 and 100.");
  }
  const n = Number(raw);
  if (n < 1 || n > MAX_LIST_LIMIT) {
    throw badRequest("limit must be an integer between 1 and 100.");
  }
  return n;
}

function parseAfterSeq(raw: string | undefined): number {
  if (raw === undefined || raw === "") return 0;
  if (!/^(0|[1-9][0-9]{0,9})$/.test(raw)) {
    throw badRequest("afterSeq must be a non-negative integer.");
  }
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw badRequest("afterSeq must be a non-negative integer.");
  }
  return n;
}

function parseStatusFilter(
  raw: string | undefined,
): readonly WorkLedgerStatus[] | null {
  if (raw === undefined || raw === "") return null;
  if (raw.length > MAX_STATUS_FILTER_LENGTH) {
    throw badRequest("Invalid status filter.");
  }
  if (raw === "active") return WORK_LEDGER_ACTIVE_STATUSES;
  const parts = raw.split(",").map((part) => part.trim());
  const out: WorkLedgerStatus[] = [];
  for (const part of parts) {
    if (!isWorkLedgerStatus(part)) {
      throw badRequest(`Unknown work ledger status '${part}'.`);
    }
    if (!out.includes(part)) out.push(part);
  }
  return out;
}

interface ItemCursor {
  updatedAt: Date;
  workId: string;
}

function encodeCursor(row: WorkItemRow): string {
  return Buffer.from(
    JSON.stringify({
      updatedAt: row.updated_at.toISOString(),
      workId: row.work_id,
    }),
    "utf8",
  ).toString("base64url");
}

function decodeCursor(raw: string): ItemCursor {
  if (raw.length > MAX_CURSOR_LENGTH) {
    throw badRequest("Invalid cursor.");
  }
  try {
    const parsed = JSON.parse(
      Buffer.from(raw, "base64url").toString("utf8"),
    ) as unknown;
    if (
      !parsed ||
      typeof parsed !== "object" ||
      typeof (parsed as { updatedAt?: unknown }).updatedAt !== "string" ||
      typeof (parsed as { workId?: unknown }).workId !== "string"
    ) {
      throw new Error("malformed");
    }
    const workId = (parsed as { workId: string }).workId;
    if (!isWorkLedgerId(workId)) throw new Error("bad workId");
    const updatedAt = new Date((parsed as { updatedAt: string }).updatedAt);
    if (Number.isNaN(updatedAt.getTime())) throw new Error("bad date");
    return { updatedAt, workId };
  } catch {
    throw badRequest("Invalid cursor.");
  }
}

function assertCanonicalItemAad(params: {
  aad: string;
  scopeId: string;
  epoch: number;
  workId: string;
  version: number;
}): void {
  let expected: string;
  try {
    expected = buildWorkItemAad({
      scopeId: params.scopeId,
      epoch: params.epoch,
      workId: params.workId,
      version: params.version,
    });
  } catch {
    throw badRequest("Invalid metadata for canonical work item AAD.");
  }
  if (params.aad !== expected) {
    throw badRequest(
      "aad must match the canonical work item metadata binding for this scope, epoch, workId, and version.",
    );
  }
}

function assertCanonicalEventAad(params: {
  aad: string;
  scopeId: string;
  epoch: number;
  workId: string;
  eventId: string;
}): void {
  let expected: string;
  try {
    expected = buildWorkEventAad({
      scopeId: params.scopeId,
      epoch: params.epoch,
      workId: params.workId,
      eventId: params.eventId,
    });
  } catch {
    throw badRequest("Invalid metadata for canonical work event AAD.");
  }
  if (params.aad !== expected) {
    throw badRequest(
      "aad must match the canonical work event metadata binding for this scope, epoch, workId, and eventId.",
    );
  }
}

function serializeItem(row: WorkItemRow): WorkLedgerItem {
  return {
    workId: row.work_id,
    scopeId: row.scope_id,
    epoch: row.epoch,
    version: row.version,
    status: row.status,
    creatorUserId: row.creator_user_id,
    ownerUserId: row.owner_user_id,
    requesterUserId: row.requester_user_id,
    updatedByUserId: row.updated_by_user_id,
    updatedByDeviceId: row.updated_by_device_id,
    ciphertext: row.ciphertext,
    nonce: row.nonce,
    aad: row.aad,
    latestEventSeq: row.latest_event_seq,
    createdAt: row.created_at.toISOString(),
    updatedAt: row.updated_at.toISOString(),
  };
}

function serializeEvent(row: WorkEventRow): WorkLedgerEvent {
  return {
    workId: row.work_id,
    seq: row.seq,
    eventId: row.event_id,
    scopeId: row.scope_id,
    epoch: row.epoch,
    kind: row.kind,
    actorUserId: row.actor_user_id,
    actorDeviceId: row.actor_device_id,
    ciphertext: row.ciphertext,
    nonce: row.nonce,
    aad: row.aad,
    createdAt: row.created_at.toISOString(),
  };
}

function conflictDetailFrom(
  row: WorkItemRow,
  expectedVersion: number,
): WorkLedgerConflictDetail {
  return {
    workId: row.work_id,
    expectedVersion,
    currentVersion: row.version,
    currentStatus: row.status,
    latestEventSeq: row.latest_event_seq,
    updatedAt: row.updated_at.toISOString(),
    item: serializeItem(row),
  };
}

async function assertActiveWriteEpoch(
  db: Db,
  scopeId: string,
  epoch: number,
): Promise<void> {
  const latest = await db
    .selectFrom("scope_epochs")
    .select(["epoch", "rotate_required"])
    .where("scope_id", "=", scopeId)
    .orderBy("epoch", "desc")
    .limit(1)
    .executeTakeFirst();
  if (!latest) {
    throw badRequest(
      `Scope epoch ${epoch} does not exist for scope ${scopeId}.`,
    );
  }
  if (latest.rotate_required) {
    throw new ApiFailure(
      409,
      "conflict",
      `Scope ${scopeId} requires epoch rotation before accepting writes.`,
    );
  }
  if (epoch !== latest.epoch) {
    throw new ApiFailure(
      409,
      "conflict",
      `Scope epoch ${epoch} is not the active write epoch (${latest.epoch}) for scope ${scopeId}.`,
    );
  }
}

async function authorizeWorkItemAccess(
  db: Db,
  workId: string,
  scopeId: string,
  userId: string,
  action: "read" | "write",
  extension?: ServerExtension,
): Promise<void> {
  try {
    await authorizeScopeAccess(db, scopeId, userId, action, extension);
  } catch (error) {
    if (error instanceof ApiFailure && error.status === 403) {
      throw notFound(`Work item '${workId}' not found.`);
    }
    throw error;
  }
}

async function resolveScopeMemberIds(
  trx: Transaction<Tables>,
  scopeId: string,
  callerUserId: string,
  extension?: ServerExtension,
): Promise<string[]> {
  if (scopeId.startsWith("personal:")) {
    return [callerUserId];
  }
  const fromExtension = extension?.cloudStateScope?.listAuthorizedMembers
    ? await extension.cloudStateScope.listAuthorizedMembers(trx, scopeId)
    : null;
  let candidateIds: string[];
  if (fromExtension !== null) {
    candidateIds = fromExtension.map((member) => member.userId);
  } else {
    const rows = await trx
      .selectFrom("scope_members")
      .select("user_id")
      .where("scope_id", "=", scopeId)
      .where("revoked_at", "is", null)
      .execute();
    candidateIds = rows.map((row) => row.user_id);
  }
  const unique = new Set<string>(candidateIds);
  unique.add(callerUserId);
  const idList = [...unique];
  if (idList.length === 0) return [];
  const liveUsers = await trx
    .selectFrom("users")
    .select("id")
    .where("id", "in", idList)
    .where("deleted_at", "is", null)
    .where("frozen_at", "is", null)
    .execute();
  return liveUsers.map((row) => row.id);
}

function assertMemberUserId(
  targetUserId: string,
  label: string,
  memberSet: ReadonlySet<string>,
): void {
  if (!memberSet.has(targetUserId)) {
    throw forbidden(
      `${label} '${targetUserId}' is not an active member of this scope.`,
    );
  }
}

async function emitWorkLedgerChange(
  trx: Transaction<Tables>,
  item: WorkItemRow,
  caller: WorkLedgerCaller,
  recipients: readonly string[],
): Promise<void> {
  if (recipients.length === 0) return;
  const meta: WorkLedgerEventMeta = {
    scopeId: item.scope_id,
    workVersion: item.version,
    latestEventSeq: item.latest_event_seq,
    workStatus: item.status,
    actorUserId: caller.userId,
    actorDeviceId: caller.deviceKey,
  };
  await appendEvents(
    trx,
    recipients.map((userId) => ({
      userId,
      type: WORK_LEDGER_EVENT_TYPE,
      subject: item.work_id,
      meta: meta as unknown as Record<string, unknown>,
    })),
  );
}

export async function createWorkItem(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  body: WorkLedgerItemCreateRequest,
  extension?: ServerExtension,
): Promise<{ item: WorkLedgerItem; initialEvent: WorkLedgerEvent | null }> {
  const workId = assertCreateWorkId(body.workId);
  const scopeId = assertScopeId(body.scopeId);

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, caller.userId);
    await authorizeScopeAccess(trx, scopeId, caller.userId, "write", extension);
    await sql`select pg_advisory_xact_lock_shared(hashtext(${`scope:${scopeId}`}))`.execute(
      trx,
    );
    await authorizeScopeAccess(trx, scopeId, caller.userId, "write", extension);

    await assertActiveWriteEpoch(trx, scopeId, body.epoch);
    assertCanonicalItemAad({
      aad: body.aad,
      scopeId,
      epoch: body.epoch,
      workId,
      version: 1,
    });

    if (body.initialEvent) {
      assertEventId(body.initialEvent.eventId);
      assertCanonicalEventAad({
        aad: body.initialEvent.aad,
        scopeId,
        epoch: body.epoch,
        workId,
        eventId: body.initialEvent.eventId,
      });
    }

    const recipients = await resolveScopeMemberIds(
      trx,
      scopeId,
      caller.userId,
      extension,
    );
    const memberSet = new Set(recipients);

    const ownerUserId = body.ownerUserId ?? null;
    if (ownerUserId !== null) {
      assertMemberUserId(ownerUserId, "ownerUserId", memberSet);
    }
    const requesterUserId = body.requesterUserId ?? caller.userId;
    assertMemberUserId(requesterUserId, "requesterUserId", memberSet);

    await sql`select pg_advisory_xact_lock(hashtext(${`work_ledger:${workId}`}))`.execute(
      trx,
    );

    const existing = await trx
      .selectFrom("work_items")
      .selectAll()
      .where("work_id", "=", workId)
      .executeTakeFirst();
    if (existing) {
      if (existing.scope_id === scopeId) {
        throw new WorkLedgerConflictFailure(
          `Work item '${workId}' already exists.`,
          conflictDetailFrom(existing, 0),
        );
      }
      throw badRequest(
        "Invalid or unavailable workId; generate a fresh high-entropy workId.",
      );
    }

    const status: WorkLedgerStatus = body.status ?? "open";
    const now = new Date();
    const initialSeq = body.initialEvent ? 1 : 0;

    const inserted = await trx
      .insertInto("work_items")
      .values({
        work_id: workId,
        scope_id: scopeId,
        epoch: body.epoch,
        version: 1,
        status,
        creator_user_id: caller.userId,
        owner_user_id: ownerUserId,
        requester_user_id: requesterUserId,
        updated_by_user_id: caller.userId,
        updated_by_device_id: caller.deviceKey,
        ciphertext: body.ciphertext,
        nonce: body.nonce,
        aad: body.aad,
        latest_event_seq: initialSeq,
        updated_at: now,
      })
      .returningAll()
      .executeTakeFirstOrThrow();

    let insertedEvent: WorkEventRow | null = null;
    if (body.initialEvent) {
      insertedEvent = await trx
        .insertInto("work_events")
        .values({
          work_id: workId,
          seq: 1,
          event_id: body.initialEvent.eventId,
          scope_id: scopeId,
          epoch: body.epoch,
          kind: body.initialEvent.kind,
          actor_user_id: caller.userId,
          actor_device_id: caller.deviceKey,
          ciphertext: body.initialEvent.ciphertext,
          nonce: body.initialEvent.nonce,
          aad: body.initialEvent.aad,
        })
        .returningAll()
        .executeTakeFirstOrThrow();
    }

    await emitWorkLedgerChange(trx, inserted, caller, recipients);
    return {
      item: serializeItem(inserted),
      initialEvent: insertedEvent ? serializeEvent(insertedEvent) : null,
    };
  });
}

export interface ListWorkItemsQuery {
  status?: string;
  ownerUserId?: string;
  requesterUserId?: string;
  since?: string;
  cursor?: string;
  limit?: string;
}

export async function listWorkItems(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  rawScopeId: string,
  query: ListWorkItemsQuery,
  extension?: ServerExtension,
): Promise<WorkLedgerItemListResponse> {
  const scopeId = assertScopeId(rawScopeId);
  const statuses = parseStatusFilter(query.status);
  const ownerUserId =
    query.ownerUserId !== undefined && query.ownerUserId !== ""
      ? assertUserIdFilter(query.ownerUserId, "ownerUserId")
      : null;
  const requesterUserId =
    query.requesterUserId !== undefined && query.requesterUserId !== ""
      ? assertUserIdFilter(query.requesterUserId, "requesterUserId")
      : null;
  const since =
    query.since !== undefined && query.since !== ""
      ? parseIsoDate(query.since, "since")
      : null;
  const cursor =
    query.cursor !== undefined && query.cursor !== ""
      ? decodeCursor(query.cursor)
      : null;
  const limit = parseLimit(query.limit);

  await authorizeScopeAccess(db, scopeId, caller.userId, "read", extension);

  let stmt = db
    .selectFrom("work_items")
    .selectAll()
    .where("scope_id", "=", scopeId);

  if (statuses !== null) {
    stmt = stmt.where("status", "in", [...statuses]);
  }
  if (ownerUserId !== null) {
    stmt = stmt.where("owner_user_id", "=", ownerUserId);
  }
  if (requesterUserId !== null) {
    stmt = stmt.where("requester_user_id", "=", requesterUserId);
  }
  if (since !== null) {
    stmt = stmt.where("updated_at", ">=", since);
  }
  if (cursor !== null) {
    stmt = stmt.where((eb) =>
      eb.or([
        eb("updated_at", "<", cursor.updatedAt),
        eb.and([
          eb("updated_at", "=", cursor.updatedAt),
          eb("work_id", "<", cursor.workId),
        ]),
      ]),
    );
  }

  const serverTime = new Date().toISOString();
  const rows = await stmt
    .orderBy("updated_at", "desc")
    .orderBy("work_id", "desc")
    .limit(limit + 1)
    .execute();

  const hasMore = rows.length > limit;
  const page = hasMore ? rows.slice(0, limit) : rows;
  const last = hasMore ? page[page.length - 1] : undefined;

  return {
    scopeId,
    items: page.map(serializeItem),
    nextCursor: last ? encodeCursor(last) : null,
    serverTime,
  };
}

export async function getWorkItem(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  rawWorkId: string,
  extension?: ServerExtension,
): Promise<WorkLedgerItem> {
  const workId = assertWorkId(rawWorkId);
  const row = await db
    .selectFrom("work_items")
    .selectAll()
    .where("work_id", "=", workId)
    .executeTakeFirst();
  if (!row) {
    throw notFound(`Work item '${workId}' not found.`);
  }
  await authorizeWorkItemAccess(
    db,
    workId,
    row.scope_id,
    caller.userId,
    "read",
    extension,
  );
  return serializeItem(row);
}

export async function updateWorkItem(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  rawWorkId: string,
  body: WorkLedgerItemUpdateRequest,
  ifMatchHeader: string | undefined,
  extension?: ServerExtension,
): Promise<WorkLedgerItem> {
  const workId = assertWorkId(rawWorkId);
  const headerVersion = parseIfMatchVersion(ifMatchHeader, workId);
  if (headerVersion !== null && headerVersion !== body.expectedVersion) {
    throw badRequest(
      "If-Match header version does not match expectedVersion in request body.",
    );
  }
  if (body.clearOwner && body.ownerUserId !== undefined) {
    throw badRequest("Cannot specify both clearOwner and ownerUserId.");
  }

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, caller.userId);
    const lookup = await trx
      .selectFrom("work_items")
      .select("scope_id")
      .where("work_id", "=", workId)
      .executeTakeFirst();
    if (!lookup) {
      throw notFound(`Work item '${workId}' not found.`);
    }

    await authorizeWorkItemAccess(
      trx,
      workId,
      lookup.scope_id,
      caller.userId,
      "write",
      extension,
    );
    await sql`select pg_advisory_xact_lock_shared(hashtext(${`scope:${lookup.scope_id}`}))`.execute(
      trx,
    );
    await authorizeWorkItemAccess(
      trx,
      workId,
      lookup.scope_id,
      caller.userId,
      "write",
      extension,
    );

    const existing = await trx
      .selectFrom("work_items")
      .selectAll()
      .where("work_id", "=", workId)
      .where("scope_id", "=", lookup.scope_id)
      .forUpdate()
      .executeTakeFirst();
    if (!existing) {
      throw notFound(`Work item '${workId}' not found.`);
    }

    if (existing.version !== body.expectedVersion) {
      throw new WorkLedgerConflictFailure(
        `Version conflict on work item '${workId}': expected ${body.expectedVersion}, current ${existing.version}.`,
        conflictDetailFrom(existing, body.expectedVersion),
      );
    }

    if (body.epoch < existing.epoch) {
      throw badRequest(
        `Cannot downgrade work item epoch from ${existing.epoch} to ${body.epoch}.`,
      );
    }
    await assertActiveWriteEpoch(trx, existing.scope_id, body.epoch);

    const nextVersion = existing.version + 1;
    assertCanonicalItemAad({
      aad: body.aad,
      scopeId: existing.scope_id,
      epoch: body.epoch,
      workId,
      version: nextVersion,
    });

    const recipients = await resolveScopeMemberIds(
      trx,
      existing.scope_id,
      caller.userId,
      extension,
    );
    const memberSet = new Set(recipients);

    let nextOwner = existing.owner_user_id;
    if (body.clearOwner) {
      nextOwner = null;
    } else if (body.ownerUserId !== undefined) {
      assertMemberUserId(body.ownerUserId, "ownerUserId", memberSet);
      nextOwner = body.ownerUserId;
    }

    let nextRequester = existing.requester_user_id;
    if (body.requesterUserId !== undefined) {
      assertMemberUserId(body.requesterUserId, "requesterUserId", memberSet);
      nextRequester = body.requesterUserId;
    }

    const updated = await trx
      .updateTable("work_items")
      .set({
        epoch: body.epoch,
        version: nextVersion,
        status: body.status ?? existing.status,
        owner_user_id: nextOwner,
        requester_user_id: nextRequester,
        updated_by_user_id: caller.userId,
        updated_by_device_id: caller.deviceKey,
        ciphertext: body.ciphertext,
        nonce: body.nonce,
        aad: body.aad,
        updated_at: new Date(),
      })
      .where("work_id", "=", workId)
      .returningAll()
      .executeTakeFirstOrThrow();

    await emitWorkLedgerChange(trx, updated, caller, recipients);
    return serializeItem(updated);
  });
}

export async function appendWorkEvent(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  rawWorkId: string,
  body: WorkLedgerEventAppendRequest,
  ifMatchHeader: string | undefined,
  extension?: ServerExtension,
): Promise<WorkLedgerEventAppendResponse> {
  const workId = assertWorkId(rawWorkId);
  const eventId = assertEventId(body.eventId);
  const headerVersion = parseIfMatchVersion(ifMatchHeader, workId);
  if (
    body.itemUpdate &&
    headerVersion !== null &&
    headerVersion !== body.itemUpdate.expectedVersion
  ) {
    throw badRequest(
      "If-Match header version does not match itemUpdate.expectedVersion.",
    );
  }
  if (
    body.itemUpdate &&
    body.itemUpdate.clearOwner &&
    body.itemUpdate.ownerUserId !== undefined
  ) {
    throw badRequest("Cannot specify both clearOwner and ownerUserId.");
  }

  return db.transaction().execute(async (trx) => {
    await holdStanding(trx, caller.userId);
    const lookup = await trx
      .selectFrom("work_items")
      .select("scope_id")
      .where("work_id", "=", workId)
      .executeTakeFirst();
    if (!lookup) {
      throw notFound(`Work item '${workId}' not found.`);
    }

    await authorizeWorkItemAccess(
      trx,
      workId,
      lookup.scope_id,
      caller.userId,
      "write",
      extension,
    );
    await sql`select pg_advisory_xact_lock_shared(hashtext(${`scope:${lookup.scope_id}`}))`.execute(
      trx,
    );
    await authorizeWorkItemAccess(
      trx,
      workId,
      lookup.scope_id,
      caller.userId,
      "write",
      extension,
    );

    const existing = await trx
      .selectFrom("work_items")
      .selectAll()
      .where("work_id", "=", workId)
      .where("scope_id", "=", lookup.scope_id)
      .forUpdate()
      .executeTakeFirst();
    if (!existing) {
      throw notFound(`Work item '${workId}' not found.`);
    }

    const priorEvent = await trx
      .selectFrom("work_events")
      .selectAll()
      .where("work_id", "=", workId)
      .where("event_id", "=", eventId)
      .executeTakeFirst();
    if (priorEvent) {
      if (
        priorEvent.actor_user_id !== caller.userId ||
        priorEvent.kind !== body.kind ||
        priorEvent.epoch !== body.epoch ||
        priorEvent.aad !== body.aad
      ) {
        throw new ApiFailure(
          409,
          "conflict",
          `Event '${eventId}' already exists with different actor or metadata.`,
        );
      }
      if (
        body.itemUpdate &&
        existing.version <= body.itemUpdate.expectedVersion
      ) {
        throw new WorkLedgerConflictFailure(
          `Event '${eventId}' already exists without the requested itemUpdate.`,
          conflictDetailFrom(existing, body.itemUpdate.expectedVersion),
        );
      }
      return {
        event: serializeEvent(priorEvent),
        item: serializeItem(existing),
        deduplicated: true,
      };
    }

    if (body.epoch < existing.epoch) {
      throw badRequest(
        `Cannot append work event under epoch ${body.epoch} older than current item epoch ${existing.epoch}.`,
      );
    }
    await assertActiveWriteEpoch(trx, existing.scope_id, body.epoch);
    assertCanonicalEventAad({
      aad: body.aad,
      scopeId: existing.scope_id,
      epoch: body.epoch,
      workId,
      eventId,
    });

    const recipients = await resolveScopeMemberIds(
      trx,
      existing.scope_id,
      caller.userId,
      extension,
    );
    const memberSet = new Set(recipients);

    let itemUpdatePatch: {
      epoch: number;
      version: number;
      status: WorkLedgerStatus;
      owner_user_id: string | null;
      requester_user_id: string | null;
      updated_by_user_id: string;
      updated_by_device_id: string | null;
      ciphertext: string;
      nonce: string;
      aad: string;
    } | null = null;

    if (body.itemUpdate) {
      const upd = body.itemUpdate;
      if (existing.version !== upd.expectedVersion) {
        throw new WorkLedgerConflictFailure(
          `Version conflict on work item '${workId}': expected ${upd.expectedVersion}, current ${existing.version}.`,
          conflictDetailFrom(existing, upd.expectedVersion),
        );
      }
      if (upd.epoch < existing.epoch) {
        throw badRequest(
          `Cannot downgrade work item epoch from ${existing.epoch} to ${upd.epoch}.`,
        );
      }
      if (upd.epoch !== body.epoch) {
        await assertActiveWriteEpoch(trx, existing.scope_id, upd.epoch);
      }
      const nextVersion = existing.version + 1;
      assertCanonicalItemAad({
        aad: upd.aad,
        scopeId: existing.scope_id,
        epoch: upd.epoch,
        workId,
        version: nextVersion,
      });

      let nextOwner = existing.owner_user_id;
      if (upd.clearOwner) {
        nextOwner = null;
      } else if (upd.ownerUserId !== undefined) {
        assertMemberUserId(upd.ownerUserId, "ownerUserId", memberSet);
        nextOwner = upd.ownerUserId;
      }
      let nextRequester = existing.requester_user_id;
      if (upd.requesterUserId !== undefined) {
        assertMemberUserId(upd.requesterUserId, "requesterUserId", memberSet);
        nextRequester = upd.requesterUserId;
      }
      itemUpdatePatch = {
        epoch: upd.epoch,
        version: nextVersion,
        status: upd.status ?? existing.status,
        owner_user_id: nextOwner,
        requester_user_id: nextRequester,
        updated_by_user_id: caller.userId,
        updated_by_device_id: caller.deviceKey,
        ciphertext: upd.ciphertext,
        nonce: upd.nonce,
        aad: upd.aad,
      };
    }

    const nextSeq = existing.latest_event_seq + 1;
    const insertedEvent = await trx
      .insertInto("work_events")
      .values({
        work_id: workId,
        seq: nextSeq,
        event_id: eventId,
        scope_id: existing.scope_id,
        epoch: body.epoch,
        kind: body.kind,
        actor_user_id: caller.userId,
        actor_device_id: caller.deviceKey,
        ciphertext: body.ciphertext,
        nonce: body.nonce,
        aad: body.aad,
      })
      .returningAll()
      .executeTakeFirstOrThrow();

    const updatedItem = await trx
      .updateTable("work_items")
      .set({
        ...(itemUpdatePatch ?? {}),
        latest_event_seq: nextSeq,
        updated_at: new Date(),
      })
      .where("work_id", "=", workId)
      .returningAll()
      .executeTakeFirstOrThrow();

    await emitWorkLedgerChange(trx, updatedItem, caller, recipients);
    return {
      event: serializeEvent(insertedEvent),
      item: serializeItem(updatedItem),
      deduplicated: false,
    };
  });
}

export async function listWorkEvents(
  db: Kysely<Tables>,
  caller: WorkLedgerCaller,
  rawWorkId: string,
  query: { afterSeq?: string; limit?: string },
  extension?: ServerExtension,
): Promise<WorkLedgerEventListResponse> {
  const workId = assertWorkId(rawWorkId);
  const afterSeq = parseAfterSeq(query.afterSeq);
  const limit = parseLimit(query.limit);

  const item = await db
    .selectFrom("work_items")
    .select(["scope_id", "latest_event_seq"])
    .where("work_id", "=", workId)
    .executeTakeFirst();
  if (!item) {
    throw notFound(`Work item '${workId}' not found.`);
  }

  await authorizeWorkItemAccess(
    db,
    workId,
    item.scope_id,
    caller.userId,
    "read",
    extension,
  );

  const rows = await db
    .selectFrom("work_events")
    .selectAll()
    .where("work_id", "=", workId)
    .where("seq", ">", afterSeq)
    .orderBy("seq", "asc")
    .limit(limit + 1)
    .execute();

  const hasMore = rows.length > limit;
  const page = hasMore ? rows.slice(0, limit) : rows;

  return {
    workId,
    events: page.map(serializeEvent),
    latestSeq: item.latest_event_seq,
    hasMore,
  };
}
