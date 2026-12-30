import {
  ASK_INBOX_ACTIVE_STATUSES,
  ASK_INBOX_EVENT_TYPE,
  ASK_INBOX_RETENTION_MS,
  ASK_INBOX_STALE_HOST_MS,
  ASK_INBOX_TERMINAL_STATUSES,
  type AskInboxCloseReason,
  type AskInboxEventMeta,
  type AskInboxStatus,
} from "@sikemux/protocol/ask-inbox";
import { sql, type Kysely, type Transaction } from "kysely";

import type { Tables } from "../db.ts";
import { appendEvents } from "../events/log.ts";
import type { Presence } from "../live/hub.ts";
import type { Logger } from "../log.ts";

const DEFAULT_SWEEP_BATCH_LIMIT = 200;

export type AskInboxPresence = Pick<Presence, "mayBeOnline"> &
  Partial<Pick<Presence, "online" | "onlineHostKeys">>;

export interface AskInboxSweepOptions {
  /** Override current clock (for deterministic tests). */
  now?: Date;
  /** Tier 2 grace window before an offline host's active asks expire (default 24h). */
  staleHostMs?: number;
  /** Tier 3 retention window before terminal asks are purged (default 30d). */
  retentionMs?: number;
  /** Maximum rows processed per tier per sweep tick (default 200). */
  batchLimit?: number;
  /** Live presence tracker so connected or recently-restarting hosts are never treated as stale. */
  presence?: AskInboxPresence;
}

export interface AskInboxSweepResult {
  revokedHostExpired: number;
  staleHostExpired: number;
  snoozedWoken: number;
  ttlExpired: number;
  terminalPurged: number;
}

interface TransitionedRow {
  user_id: string;
  ask_id: string;
  origin_host_id: string;
  version: number;
  status: AskInboxStatus;
  close_reason: AskInboxCloseReason | null;
}

async function emitSweeperReceipts(
  trx: Transaction<Tables>,
  rows: readonly TransitionedRow[],
): Promise<void> {
  if (rows.length === 0) return;
  await appendEvents(
    trx,
    rows.map((row) => {
      const meta: AskInboxEventMeta = {
        askVersion: row.version,
        askStatus: row.status,
        originHostId: row.origin_host_id,
        actorDeviceId: null,
        closeReason: row.close_reason,
      };
      return {
        userId: row.user_id,
        type: ASK_INBOX_EVENT_TYPE,
        subject: row.ask_id,
        meta: meta as unknown as Record<string, unknown>,
      };
    }),
  );
}

/**
 * Tier 1 immediate hook (invoked inside removeDevice): marks every active ask
 * from a revoked/unpaired host as expired (`host_revoked`) and broadcasts live
 * sync receipts in the same transaction.
 */
export async function expireAsksForRevokedHost(
  trx: Transaction<Tables>,
  userId: string,
  hostKey: string,
): Promise<number> {
  const expired = await trx
    .updateTable("ask_inbox")
    .set({
      version: sql<number>`version + 1`,
      status: "expired",
      close_reason: "host_revoked",
      snoozed_until: null,
      updated_at: sql<Date>`now()`,
    })
    .where("user_id", "=", userId)
    .where("origin_host_id", "=", hostKey)
    .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
    .returning([
      "user_id",
      "ask_id",
      "origin_host_id",
      "version",
      "status",
      "close_reason",
    ])
    .execute();

  await emitSweeperReceipts(trx, expired);
  return expired.length;
}

/**
 * Defense-in-depth key hygiene: removes a revoked device's wrapped DEK slots
 * when that host or client is removed from the account.
 */
export async function removeKeySlotsForRevokedDevice(
  trx: Transaction<Tables>,
  userId: string,
  deviceKey: string,
): Promise<number> {
  const deleted = await trx
    .deleteFrom("ask_inbox_keys")
    .where("user_id", "=", userId)
    .where("recipient_device_id", "=", deviceKey)
    .executeTakeFirst();
  return Number(deleted.numDeletedRows);
}

/**
 * Tier 1 safety-net sweep: atomically catches active asks whose origin host no
 * longer exists in `devices` using FOR UPDATE SKIP LOCKED.
 */
async function sweepOrphanedHostAsks(
  db: Kysely<Tables>,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const result = await sql<TransitionedRow>`
      with orphans as (
        select a.user_id, a.ask_id
        from ask_inbox a
        left join devices d
          on d.key = a.origin_host_id
          and d.user_id = a.user_id
        where a.status in (${sql.join(ASK_INBOX_ACTIVE_STATUSES)})
          and d.key is null
        order by a.updated_at asc, a.ask_id asc
        for update of a skip locked
        limit ${batchLimit}
      )
      update ask_inbox a
      set version = a.version + 1,
          status = 'expired',
          close_reason = 'host_revoked',
          snoozed_until = null,
          updated_at = now()
      from orphans o
      where a.user_id = o.user_id
        and a.ask_id = o.ask_id
        and a.status in (${sql.join(ASK_INBOX_ACTIVE_STATUSES)})
      returning a.user_id, a.ask_id, a.origin_host_id, a.version, a.status, a.close_reason
    `.execute(trx);

    await emitSweeperReceipts(trx, result.rows);
    return result.rows.length;
  });
}

/**
 * Tier 2 sweep: expires active asks whose origin host has been offline past
 * the stale grace window (`staleHostMs`, default 24h), excluding online hosts
 * in SQL so active long-lived hosts never starve offline hosts behind `limit`.
 */
async function sweepStaleHostAsks(
  db: Kysely<Tables>,
  now: Date,
  staleCutoff: Date,
  batchLimit: number,
  presence?: AskInboxPresence,
): Promise<number> {
  const onlineHostKeys = presence?.onlineHostKeys
    ? [...presence.onlineHostKeys()]
    : [];
  const nowMs = now.getTime();

  return db.transaction().execute(async (trx) => {
    let query = trx
      .selectFrom("ask_inbox")
      .innerJoin("devices", (join) =>
        join
          .onRef("devices.key", "=", "ask_inbox.origin_host_id")
          .onRef("devices.user_id", "=", "ask_inbox.user_id"),
      )
      .select([
        "ask_inbox.user_id",
        "ask_inbox.ask_id",
        "ask_inbox.origin_host_id",
        "devices.last_seen_at",
      ])
      .where("ask_inbox.status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
      .where(
        sql<boolean>`coalesce(devices.last_seen_at, devices.created_at) <= ${staleCutoff}`,
      );

    if (onlineHostKeys.length > 0) {
      query = query.where(
        sql<boolean>`not (ask_inbox.origin_host_id = any(${onlineHostKeys}::text[]))`,
      );
    }

    const candidates = await query
      .orderBy(sql`coalesce(devices.last_seen_at, devices.created_at)`, "asc")
      .orderBy("ask_inbox.ask_id", "asc")
      .forUpdate("ask_inbox")
      .skipLocked()
      .limit(batchLimit)
      .execute();

    const offline = presence
      ? candidates.filter(
          (row) =>
            !presence.mayBeOnline(row.origin_host_id, row.last_seen_at, nowMs),
        )
      : candidates;
    if (offline.length === 0) return 0;

    const userIds = offline.map((c) => c.user_id);
    const askIds = offline.map((c) => c.ask_id);

    const updated = await sql<TransitionedRow>`
      update ask_inbox a
      set version = a.version + 1,
          status = 'expired',
          close_reason = 'host_stale',
          snoozed_until = null,
          updated_at = now()
      from unnest(${userIds}::text[], ${askIds}::text[]) as target(user_id, ask_id)
      where a.user_id = target.user_id
        and a.ask_id = target.ask_id
        and a.status in (${sql.join(ASK_INBOX_ACTIVE_STATUSES)})
      returning a.user_id, a.ask_id, a.origin_host_id, a.version, a.status, a.close_reason
    `.execute(trx);

    await emitSweeperReceipts(trx, updated.rows);
    return updated.rows.length;
  });
}

/**
 * Atomically wakes snoozed asks whose `snoozed_until` has passed while still within TTL.
 */
async function wakeDueSnoozedAsks(
  db: Kysely<Tables>,
  now: Date,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const result = await sql<TransitionedRow>`
      with due as (
        select user_id, ask_id
        from ask_inbox
        where status = 'snoozed'
          and snoozed_until is not null
          and snoozed_until <= ${now}
          and expires_at > ${now}
        order by snoozed_until asc, ask_id asc
        for update skip locked
        limit ${batchLimit}
      )
      update ask_inbox a
      set version = a.version + 1,
          status = 'open',
          snoozed_until = null,
          updated_at = now()
      from due
      where a.user_id = due.user_id
        and a.ask_id = due.ask_id
        and a.status = 'snoozed'
        and a.snoozed_until is not null
        and a.snoozed_until <= ${now}
        and a.expires_at > ${now}
      returning a.user_id, a.ask_id, a.origin_host_id, a.version, a.status, a.close_reason
    `.execute(trx);

    await emitSweeperReceipts(trx, result.rows);
    return result.rows.length;
  });
}

/**
 * Tier 3a sweep: atomically enforces the hard TTL (`expires_at <= now`) on active asks.
 */
async function sweepHardTtlAsks(
  db: Kysely<Tables>,
  now: Date,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const result = await sql<TransitionedRow>`
      with due as (
        select user_id, ask_id
        from ask_inbox
        where status in (${sql.join(ASK_INBOX_ACTIVE_STATUSES)})
          and expires_at <= ${now}
        order by expires_at asc, ask_id asc
        for update skip locked
        limit ${batchLimit}
      )
      update ask_inbox a
      set version = a.version + 1,
          status = 'expired',
          close_reason = 'ttl_expired',
          snoozed_until = null,
          updated_at = now()
      from due
      where a.user_id = due.user_id
        and a.ask_id = due.ask_id
        and a.status in (${sql.join(ASK_INBOX_ACTIVE_STATUSES)})
        and a.expires_at <= ${now}
      returning a.user_id, a.ask_id, a.origin_host_id, a.version, a.status, a.close_reason
    `.execute(trx);

    await emitSweeperReceipts(trx, result.rows);
    return result.rows.length;
  });
}

/**
 * Tier 3b sweep: purges terminal asks older than the retention window so
 * Postgres remains bounded (FK cascade cleans up `ask_inbox_keys`).
 */
async function purgeTerminalAsks(
  db: Kysely<Tables>,
  retentionCutoff: Date,
  batchLimit: number,
): Promise<number> {
  const result = await sql<{ count: string }>`
    with doomed as (
      select user_id, ask_id
      from ask_inbox
      where status in (${sql.join(ASK_INBOX_TERMINAL_STATUSES)})
        and updated_at <= ${retentionCutoff}
      order by updated_at asc, ask_id asc
      for update skip locked
      limit ${batchLimit}
    ),
    deleted as (
      delete from ask_inbox a
      using doomed d
      where a.user_id = d.user_id and a.ask_id = d.ask_id
      returning 1
    )
    select count(*)::text as count from deleted
  `.execute(db);
  return Number(result.rows[0]?.count ?? 0);
}

/**
 * Runs one bounded pass of the 3-tier ghost-host and TTL sweeper for `ask_inbox`.
 */
export async function sweepAskInbox(
  db: Kysely<Tables>,
  log: Logger,
  options: AskInboxSweepOptions = {},
): Promise<AskInboxSweepResult> {
  const now = options.now ?? new Date();
  const staleHostMs = options.staleHostMs ?? ASK_INBOX_STALE_HOST_MS;
  const retentionMs = options.retentionMs ?? ASK_INBOX_RETENTION_MS;
  const batchLimit = Math.max(
    1,
    options.batchLimit ?? DEFAULT_SWEEP_BATCH_LIMIT,
  );
  const staleCutoff = new Date(now.getTime() - staleHostMs);
  const retentionCutoff = new Date(now.getTime() - retentionMs);

  const revokedHostExpired = await sweepOrphanedHostAsks(db, batchLimit);
  const staleHostExpired = await sweepStaleHostAsks(
    db,
    now,
    staleCutoff,
    batchLimit,
    options.presence,
  );
  const snoozedWoken = await wakeDueSnoozedAsks(db, now, batchLimit);
  const ttlExpired = await sweepHardTtlAsks(db, now, batchLimit);
  const terminalPurged = await purgeTerminalAsks(
    db,
    retentionCutoff,
    batchLimit,
  );

  if (
    revokedHostExpired > 0 ||
    staleHostExpired > 0 ||
    snoozedWoken > 0 ||
    ttlExpired > 0 ||
    terminalPurged > 0
  ) {
    log.info(
      {
        revokedHostExpired,
        staleHostExpired,
        snoozedWoken,
        ttlExpired,
        terminalPurged,
      },
      "swept ask_inbox",
    );
  }

  return {
    revokedHostExpired,
    staleHostExpired,
    snoozedWoken,
    ttlExpired,
    terminalPurged,
  };
}
