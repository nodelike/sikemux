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

export interface AskInboxSweepOptions {
  /** Override current clock (for deterministic tests). */
  now?: Date;
  /** Tier 2 grace window before an offline host's active asks expire (default 24h). */
  staleHostMs?: number;
  /** Tier 3 retention window before terminal asks are purged (default 30d). */
  retentionMs?: number;
  /** Maximum rows processed per tier per sweep tick (default 200). */
  batchLimit?: number;
  /** Live presence tracker so connected hosts are never treated as stale. */
  presence?: Pick<Presence, "online">;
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
 * Tier 1 safety-net sweep: catches any active asks whose origin host no longer
 * exists in `devices` (for example after an out-of-band host removal).
 */
async function sweepOrphanedHostAsks(
  db: Kysely<Tables>,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const candidates = await trx
      .selectFrom("ask_inbox")
      .leftJoin("devices", (join) =>
        join
          .onRef("devices.key", "=", "ask_inbox.origin_host_id")
          .onRef("devices.user_id", "=", "ask_inbox.user_id"),
      )
      .select(["ask_inbox.user_id", "ask_inbox.ask_id"])
      .where("ask_inbox.status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
      .where("devices.key", "is", null)
      .limit(batchLimit)
      .execute();

    if (candidates.length === 0) return 0;

    const expired: TransitionedRow[] = [];
    for (const candidate of candidates) {
      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          version: sql<number>`version + 1`,
          status: "expired",
          close_reason: "host_revoked",
          snoozed_until: null,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", candidate.user_id)
        .where("ask_id", "=", candidate.ask_id)
        .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
        .returning([
          "user_id",
          "ask_id",
          "origin_host_id",
          "version",
          "status",
          "close_reason",
        ])
        .executeTakeFirst();
      if (updated) expired.push(updated);
    }

    await emitSweeperReceipts(trx, expired);
    return expired.length;
  });
}

/**
 * Tier 2 sweep: expires active asks whose origin host has been offline past
 * the stale grace window (`staleHostMs`, default 24h) with no live connection.
 */
async function sweepStaleHostAsks(
  db: Kysely<Tables>,
  staleCutoff: Date,
  batchLimit: number,
  presence?: Pick<Presence, "online">,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const candidates = await trx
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
      ])
      .where("ask_inbox.status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
      .where(
        sql<boolean>`coalesce(devices.last_seen_at, devices.created_at) <= ${staleCutoff}`,
      )
      .limit(batchLimit)
      .execute();

    const offline = presence
      ? candidates.filter((row) => !presence.online(row.origin_host_id))
      : candidates;
    if (offline.length === 0) return 0;

    const expired: TransitionedRow[] = [];
    for (const candidate of offline) {
      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          version: sql<number>`version + 1`,
          status: "expired",
          close_reason: "host_stale",
          snoozed_until: null,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", candidate.user_id)
        .where("ask_id", "=", candidate.ask_id)
        .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
        .returning([
          "user_id",
          "ask_id",
          "origin_host_id",
          "version",
          "status",
          "close_reason",
        ])
        .executeTakeFirst();
      if (updated) expired.push(updated);
    }

    await emitSweeperReceipts(trx, expired);
    return expired.length;
  });
}

/**
 * Wakes snoozed asks whose `snoozed_until` has passed while still within TTL.
 */
async function wakeDueSnoozedAsks(
  db: Kysely<Tables>,
  now: Date,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const candidates = await trx
      .selectFrom("ask_inbox")
      .select(["user_id", "ask_id"])
      .where("status", "=", "snoozed")
      .where("snoozed_until", "<=", now)
      .where("expires_at", ">", now)
      .limit(batchLimit)
      .execute();
    if (candidates.length === 0) return 0;

    const woken: TransitionedRow[] = [];
    for (const candidate of candidates) {
      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          version: sql<number>`version + 1`,
          status: "open",
          snoozed_until: null,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", candidate.user_id)
        .where("ask_id", "=", candidate.ask_id)
        .where("status", "=", "snoozed")
        .returning([
          "user_id",
          "ask_id",
          "origin_host_id",
          "version",
          "status",
          "close_reason",
        ])
        .executeTakeFirst();
      if (updated) woken.push(updated);
    }

    await emitSweeperReceipts(trx, woken);
    return woken.length;
  });
}

/**
 * Tier 3a sweep: enforces the hard TTL (`expires_at <= now`) on active asks.
 */
async function sweepHardTtlAsks(
  db: Kysely<Tables>,
  now: Date,
  batchLimit: number,
): Promise<number> {
  return db.transaction().execute(async (trx) => {
    const candidates = await trx
      .selectFrom("ask_inbox")
      .select(["user_id", "ask_id"])
      .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
      .where("expires_at", "<=", now)
      .limit(batchLimit)
      .execute();
    if (candidates.length === 0) return 0;

    const expired: TransitionedRow[] = [];
    for (const candidate of candidates) {
      const updated = await trx
        .updateTable("ask_inbox")
        .set({
          version: sql<number>`version + 1`,
          status: "expired",
          close_reason: "ttl_expired",
          snoozed_until: null,
          updated_at: sql<Date>`now()`,
        })
        .where("user_id", "=", candidate.user_id)
        .where("ask_id", "=", candidate.ask_id)
        .where("status", "in", [...ASK_INBOX_ACTIVE_STATUSES])
        .returning([
          "user_id",
          "ask_id",
          "origin_host_id",
          "version",
          "status",
          "close_reason",
        ])
        .executeTakeFirst();
      if (updated) expired.push(updated);
    }

    await emitSweeperReceipts(trx, expired);
    return expired.length;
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
      order by updated_at asc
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
