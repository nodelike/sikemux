import { createHash } from "node:crypto";
import type {
  PushReminder,
  PushReminderAckResult,
  PushReminderCancelResult,
  PushReminderStatus,
} from "@sikemux/protocol";
import { Hono } from "hono";
import { sql, type Kysely } from "kysely";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv, type Identity } from "../auth.ts";
import type { Tables } from "../db.ts";
import {
  badRequest,
  conflict,
  forbidden,
  readBody,
  readOptionalBody,
} from "../http.ts";
import { perUser } from "../limits.ts";
import type { Logger } from "../log.ts";
import type { Pusher } from "../push/send.ts";
import { computeNextFireAt, isValidTimeZone, parseCron } from "./schedule.ts";

const TRIGGER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const DEVICE_KEY_RE = /^[0-9a-f]{64}$/;
const EVERY_CRON_RE = /^@every:(\d+)s$/;
const MIN_EVERY_SECONDS = 60;
const MAX_EVERY_SECONDS = 31_622_400;

/** Grace window after `fire_at` before cloud push fires, giving an awake host time to ack locally. */
export const REMINDER_GRACE_MS = 20_000;
export const REMINDER_BATCH_SIZE = 50;
export const MAX_PENDING_REMINDERS_PER_USER = 200;
export const REMINDER_TERMINAL_RETENTION_MS = 7 * 24 * 60 * 60_000;
const REMINDER_PUSH_TTL_SECONDS = 3600;
const REMINDER_MAX_FUTURE_MS = 367 * 24 * 60 * 60_000;
const REMINDER_MAX_PAST_MS = 24 * 60 * 60_000;

interface PushReminderRow {
  id: string;
  user_id: string;
  host_id: string;
  trigger_id: string;
  title: string;
  body: string;
  fire_at: Date;
  cron_expr: string | null;
  timezone: string;
  status: PushReminderStatus;
  dedup_key: string;
  created_at: Date;
  updated_at: Date;
}

function toWireReminder(row: PushReminderRow): PushReminder {
  return {
    id: String(row.id),
    hostId: row.host_id,
    triggerId: row.trigger_id,
    title: row.title,
    body: row.body,
    fireAt: new Date(row.fire_at).toISOString(),
    cronExpr: row.cron_expr,
    timezone: row.timezone,
    status: row.status,
    dedupKey: row.dedup_key,
    createdAt: new Date(row.created_at).toISOString(),
    updatedAt: new Date(row.updated_at).toISOString(),
  };
}

export function defaultReminderDedupKey(
  hostId: string,
  triggerId: string,
  fireAtMs: number,
): string {
  const raw = `rem:${hostId}:${triggerId}:${fireAtMs}`;
  if (raw.length <= 256) return raw;
  const hash = createHash("sha256").update(raw).digest("hex");
  return `rem:h:${hash}`;
}

export function reminderCollapseId(dedupKey: string): string {
  return createHash("sha256").update(dedupKey).digest("hex").slice(0, 32);
}

/** Validates a 5-field cron expression or `@every:<seconds>s` interval expression. */
export function validateReminderCron(cronExpr: string): string | null {
  const trimmed = cronExpr.trim();
  if (!trimmed || trimmed.length > 128) {
    return "cronExpr must be 1 to 128 characters.";
  }
  const everyMatch = EVERY_CRON_RE.exec(trimmed);
  if (everyMatch) {
    const seconds = Number(everyMatch[1]);
    if (
      !Number.isInteger(seconds) ||
      seconds < MIN_EVERY_SECONDS ||
      seconds > MAX_EVERY_SECONDS
    ) {
      return `cronExpr @every interval must be between ${MIN_EVERY_SECONDS} and ${MAX_EVERY_SECONDS} seconds.`;
    }
    return null;
  }
  if (!parseCron(trimmed)) {
    return `Invalid cronExpr: ${trimmed}`;
  }
  return null;
}

/** Computes the next UTC epoch ms strictly after `afterMs` for a recurring push reminder. */
export function computeNextReminderFireAt(
  cronExpr: string,
  timezone: string,
  afterMs: number,
): number | null {
  const trimmed = cronExpr.trim();
  const everyMatch = EVERY_CRON_RE.exec(trimmed);
  if (everyMatch) {
    const seconds = Number(everyMatch[1]);
    if (
      !Number.isInteger(seconds) ||
      seconds < MIN_EVERY_SECONDS ||
      seconds > MAX_EVERY_SECONDS
    ) {
      return null;
    }
    return afterMs + seconds * 1000;
  }
  return computeNextFireAt(
    "daily",
    { cron: trimmed },
    timezone,
    afterMs,
    false,
  );
}

function parseFireAt(raw: string, nowMs: number): Date {
  const ms = Date.parse(raw);
  if (!Number.isFinite(ms)) {
    throw badRequest("fireAt must be a valid ISO-8601 timestamp.");
  }
  if (ms < nowMs - REMINDER_MAX_PAST_MS) {
    throw badRequest("fireAt is too far in the past.");
  }
  if (ms > nowMs + REMINDER_MAX_FUTURE_MS) {
    throw badRequest("fireAt is too far in the future.");
  }
  return new Date(ms);
}

async function resolveOwnedHostId(
  db: Kysely<Tables>,
  identity: Identity,
  requestedHostId?: string,
): Promise<string> {
  if (identity.via === "host") {
    if (!identity.deviceKey) {
      throw forbidden("Host identity is required.");
    }
    if (requestedHostId && requestedHostId !== identity.deviceKey) {
      throw forbidden("A host may only manage its own push reminders.");
    }
    return identity.deviceKey;
  }
  if (!requestedHostId || !DEVICE_KEY_RE.test(requestedHostId)) {
    throw badRequest("hostId is required for session callers.");
  }
  const owned = await db
    .selectFrom("devices")
    .select("key")
    .where("key", "=", requestedHostId)
    .where("user_id", "=", identity.userId)
    .where("role", "=", "host")
    .executeTakeFirst();
  if (!owned) {
    throw forbidden("You do not own this host.");
  }
  return owned.key;
}

export interface DispatchPushRemindersOptions {
  now?: Date;
  graceMs?: number;
  batchSize?: number;
}

export interface DispatchPushRemindersResult {
  claimed: number;
  pushed: number;
  devicesSent: number;
  devicesFailed: number;
  rearmed: number;
}

/**
 * Atomically claims due `pending` push reminders whose grace window has elapsed (`FOR UPDATE SKIP LOCKED`
 * + status transition inside one Postgres transaction) so multi-instance deploys never double-fire.
 * Recurring reminders (`cron_expr IS NOT NULL`) are re-armed in the same transaction.
 */
export async function dispatchDuePushReminders(
  db: Kysely<Tables>,
  pusher: Pusher,
  log: Logger,
  opts?: DispatchPushRemindersOptions,
): Promise<DispatchPushRemindersResult> {
  const now = opts?.now ?? new Date();
  const graceMs = Math.max(0, opts?.graceMs ?? REMINDER_GRACE_MS);
  const batchSize = Math.max(1, opts?.batchSize ?? REMINDER_BATCH_SIZE);
  const cutoff = new Date(now.getTime() - graceMs);

  const { claimed, rearmed } = await db.transaction().execute(async (trx) => {
    const due = await trx
      .selectFrom("push_reminders")
      .selectAll()
      .where("status", "=", "pending")
      .where("fire_at", "<=", cutoff)
      .orderBy("fire_at", "asc")
      .orderBy("id", "asc")
      .limit(batchSize)
      .modifyEnd(sql`for update skip locked`)
      .execute();

    if (due.length === 0) {
      return { claimed: [] as PushReminderRow[], rearmed: 0 };
    }

    const ids = due.map((row) => row.id);
    const updated = await trx
      .updateTable("push_reminders")
      .set({ status: "fired", updated_at: now })
      .where("id", "in", ids)
      .where("status", "=", "pending")
      .returningAll()
      .execute();

    let rearmedCount = 0;
    for (const row of updated) {
      if (!row.cron_expr) continue;
      const nextMs = computeNextReminderFireAt(
        row.cron_expr,
        row.timezone,
        Math.max(new Date(row.fire_at).getTime(), now.getTime()),
      );
      if (nextMs === null) continue;
      const nextDedupKey = defaultReminderDedupKey(
        row.host_id,
        row.trigger_id,
        nextMs,
      );
      const inserted = await trx
        .insertInto("push_reminders")
        .values({
          user_id: row.user_id,
          host_id: row.host_id,
          trigger_id: row.trigger_id,
          title: row.title,
          body: row.body,
          fire_at: new Date(nextMs),
          cron_expr: row.cron_expr,
          timezone: row.timezone,
          status: "pending",
          dedup_key: nextDedupKey,
          updated_at: now,
        })
        .onConflict((oc) => oc.columns(["user_id", "dedup_key"]).doNothing())
        .returning("id")
        .executeTakeFirst();
      if (inserted) rearmedCount += 1;
    }

    return { claimed: updated, rearmed: rearmedCount };
  });

  let pushed = 0;
  let devicesSent = 0;
  let devicesFailed = 0;

  for (const row of claimed) {
    try {
      const result = await pusher.sendUserAlert({
        userId: row.user_id,
        collapseId: reminderCollapseId(row.dedup_key),
        title: row.title,
        body: row.body,
        ttlSeconds: REMINDER_PUSH_TTL_SECONDS,
      });
      if (result.sent > 0) pushed += 1;
      devicesSent += result.sent;
      devicesFailed += result.failed;
    } catch (error) {
      devicesFailed += 1;
      log.error(
        {
          err: error,
          reminderId: row.id,
          triggerId: row.trigger_id,
        },
        "failed to deliver server push reminder",
      );
    }
  }

  if (claimed.length > 0) {
    log.info(
      {
        claimed: claimed.length,
        pushed,
        devicesSent,
        devicesFailed,
        rearmed,
      },
      "dispatched due push reminders",
    );
  }

  return {
    claimed: claimed.length,
    pushed,
    devicesSent,
    devicesFailed,
    rearmed,
  };
}

/** Drops old terminal push reminders (`fired`, `cancelled`, `acked_by_host`) past retention. */
export async function purgePushReminders(
  db: Kysely<Tables>,
  log: Logger,
  now: Date = new Date(),
): Promise<number> {
  const cutoff = new Date(now.getTime() - REMINDER_TERMINAL_RETENTION_MS);
  const dropped = await db
    .deleteFrom("push_reminders")
    .where("status", "in", ["fired", "cancelled", "acked_by_host"])
    .where("updated_at", "<", cutoff)
    .executeTakeFirst();
  const count = Number(dropped.numDeletedRows);
  if (count > 0) {
    log.info({ reminders: count }, "purged expired push reminders");
  }
  return count;
}

/**
 * Authenticated routes for mirrored server-side push reminders (`/v1/triggers/reminders`).
 * Strictly scoped to the authenticated user's own hosts.
 */
export function pushReminderRoutes({
  db,
  verifier,
  limiter,
}: {
  db: Kysely<Tables>;
  verifier: Services["verifier"];
  limiter: Services["limiter"];
}) {
  const authed = requireIdentity(verifier, db, {
    accept: ["host", "session"],
  });
  const app = new Hono<AuthEnv>();

  app.use(authed, perUser(limiter, "push-reminders", 240));

  app.put("/", async (c) => {
    const identity = c.get("identity");
    const input = await readBody(c, "PushReminderUpsert");
    const hostId = await resolveOwnedHostId(db, identity, input.hostId);
    const now = new Date();
    const fireAt = parseFireAt(input.fireAt, now.getTime());
    const timezone = input.timezone ?? "UTC";
    if (!isValidTimeZone(timezone)) {
      throw badRequest(`Invalid IANA timezone: ${timezone}`);
    }
    const cronExpr =
      input.cronExpr !== undefined ? input.cronExpr.trim() : null;
    if (cronExpr !== null) {
      const cronError = validateReminderCron(cronExpr);
      if (cronError) throw badRequest(cronError);
    }
    const title = input.title.trim();
    const body = input.body.trim();
    if (!title || !body) {
      throw badRequest("title and body must not be blank.");
    }
    const dedupKey =
      input.dedupKey ??
      defaultReminderDedupKey(hostId, input.triggerId, fireAt.getTime());

    const { row, created } = await db.transaction().execute(async (trx) => {
      await sql`select pg_advisory_xact_lock(hashtext(${`push_reminders:${identity.userId}`}))`.execute(
        trx,
      );

      const existing = await trx
        .selectFrom("push_reminders")
        .selectAll()
        .where("user_id", "=", identity.userId)
        .where("dedup_key", "=", dedupKey)
        .executeTakeFirst();

      if (existing) {
        if (
          existing.host_id !== hostId ||
          existing.trigger_id !== input.triggerId
        ) {
          throw conflict("dedupKey already belongs to another reminder.");
        }
        // Never regress a terminal fired/acked reminder back to pending.
        if (
          existing.status === "fired" ||
          existing.status === "acked_by_host"
        ) {
          return { row: existing, created: false };
        }
        await trx
          .updateTable("push_reminders")
          .set({ status: "cancelled", updated_at: now })
          .where("user_id", "=", identity.userId)
          .where("host_id", "=", hostId)
          .where("trigger_id", "=", input.triggerId)
          .where("status", "=", "pending")
          .where("id", "<>", existing.id)
          .execute();
        if (existing.status !== "pending") {
          const activeCount = await trx
            .selectFrom("push_reminders")
            .select((eb) => eb.fn.countAll<string>().as("count"))
            .where("user_id", "=", identity.userId)
            .where("status", "=", "pending")
            .executeTakeFirstOrThrow();
          if (Number(activeCount.count) >= MAX_PENDING_REMINDERS_PER_USER) {
            throw conflict(
              `An account may have at most ${MAX_PENDING_REMINDERS_PER_USER} active push reminders.`,
            );
          }
        }
        const updated = await trx
          .updateTable("push_reminders")
          .set({
            title,
            body,
            fire_at: fireAt,
            cron_expr: cronExpr,
            timezone,
            status: "pending",
            updated_at: now,
          })
          .where("id", "=", existing.id)
          .returningAll()
          .executeTakeFirstOrThrow();
        return { row: updated, created: false };
      }

      // Rescheduling a trigger cancels its previous pending slot before checking the active cap.
      await trx
        .updateTable("push_reminders")
        .set({ status: "cancelled", updated_at: now })
        .where("user_id", "=", identity.userId)
        .where("host_id", "=", hostId)
        .where("trigger_id", "=", input.triggerId)
        .where("status", "=", "pending")
        .execute();

      const activeCount = await trx
        .selectFrom("push_reminders")
        .select((eb) => eb.fn.countAll<string>().as("count"))
        .where("user_id", "=", identity.userId)
        .where("status", "=", "pending")
        .executeTakeFirstOrThrow();
      if (Number(activeCount.count) >= MAX_PENDING_REMINDERS_PER_USER) {
        throw conflict(
          `An account may have at most ${MAX_PENDING_REMINDERS_PER_USER} active push reminders.`,
        );
      }

      const inserted = await trx
        .insertInto("push_reminders")
        .values({
          user_id: identity.userId,
          host_id: hostId,
          trigger_id: input.triggerId,
          title,
          body,
          fire_at: fireAt,
          cron_expr: cronExpr,
          timezone,
          status: "pending",
          dedup_key: dedupKey,
          updated_at: now,
        })
        .returningAll()
        .executeTakeFirstOrThrow();
      return { row: inserted, created: true };
    });

    return c.json(toWireReminder(row), created ? 201 : 200);
  });

  app.post("/:triggerId/ack", async (c) => {
    const identity = c.get("identity");
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId)) {
      throw badRequest("Invalid triggerId format.");
    }
    const input = (await readOptionalBody(c, "PushReminderAck")) ?? {};
    const hostId = await resolveOwnedHostId(db, identity, input.hostId);
    const now = new Date();
    const explicitNextFireAt =
      input.nextFireAt !== undefined
        ? parseFireAt(input.nextFireAt, now.getTime())
        : null;

    const result = await db
      .transaction()
      .execute(async (trx): Promise<PushReminderAckResult> => {
        const candidate = await trx
          .selectFrom("push_reminders")
          .selectAll()
          .where("user_id", "=", identity.userId)
          .where("host_id", "=", hostId)
          .where("trigger_id", "=", triggerId)
          .where("status", "=", "pending")
          .$if(input.dedupKey !== undefined, (q) =>
            q.where("dedup_key", "=", input.dedupKey ?? ""),
          )
          .orderBy("fire_at", "asc")
          .orderBy("id", "asc")
          .limit(1)
          .modifyEnd(sql`for update`)
          .executeTakeFirst();

        if (!candidate) {
          return { acked: false };
        }

        const acked = await trx
          .updateTable("push_reminders")
          .set({ status: "acked_by_host", updated_at: now })
          .where("id", "=", candidate.id)
          .where("status", "=", "pending")
          .returningAll()
          .executeTakeFirst();

        if (!acked) {
          return { acked: false };
        }

        let nextRow: PushReminderRow | undefined;
        let nextAt: Date | null = explicitNextFireAt;
        if (!nextAt && acked.cron_expr) {
          const nextMs = computeNextReminderFireAt(
            acked.cron_expr,
            acked.timezone,
            Math.max(new Date(acked.fire_at).getTime(), now.getTime()),
          );
          if (nextMs !== null) nextAt = new Date(nextMs);
        }

        if (nextAt) {
          const nextDedupKey =
            input.nextDedupKey ??
            defaultReminderDedupKey(hostId, triggerId, nextAt.getTime());
          const inserted = await trx
            .insertInto("push_reminders")
            .values({
              user_id: identity.userId,
              host_id: hostId,
              trigger_id: triggerId,
              title: acked.title,
              body: acked.body,
              fire_at: nextAt,
              cron_expr: acked.cron_expr,
              timezone: acked.timezone,
              status: "pending",
              dedup_key: nextDedupKey,
              updated_at: now,
            })
            .onConflict((oc) =>
              oc.columns(["user_id", "dedup_key"]).doNothing(),
            )
            .returningAll()
            .executeTakeFirst();
          if (inserted) {
            nextRow = inserted;
          }
        }

        return {
          acked: true,
          reminder: toWireReminder(acked),
          ...(nextRow ? { nextReminder: toWireReminder(nextRow) } : {}),
        };
      });

    return c.json(result, 200);
  });

  app.post("/:triggerId/cancel", async (c) => {
    const identity = c.get("identity");
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId)) {
      throw badRequest("Invalid triggerId format.");
    }
    const input = (await readOptionalBody(c, "PushReminderCancel")) ?? {};
    const hostId = await resolveOwnedHostId(db, identity, input.hostId);
    const now = new Date();

    const updated = await db
      .updateTable("push_reminders")
      .set({ status: "cancelled", updated_at: now })
      .where("user_id", "=", identity.userId)
      .where("host_id", "=", hostId)
      .where("trigger_id", "=", triggerId)
      .where("status", "=", "pending")
      .$if(input.dedupKey !== undefined, (q) =>
        q.where("dedup_key", "=", input.dedupKey ?? ""),
      )
      .executeTakeFirst();

    const body: PushReminderCancelResult = {
      cancelled: Number(updated.numUpdatedRows),
    };
    return c.json(body, 200);
  });

  app.delete("/:triggerId", async (c) => {
    const identity = c.get("identity");
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId)) {
      throw badRequest("Invalid triggerId format.");
    }
    const hostId = await resolveOwnedHostId(
      db,
      identity,
      c.req.query("hostId")?.trim() || undefined,
    );
    const now = new Date();

    await db
      .updateTable("push_reminders")
      .set({ status: "cancelled", updated_at: now })
      .where("user_id", "=", identity.userId)
      .where("host_id", "=", hostId)
      .where("trigger_id", "=", triggerId)
      .where("status", "=", "pending")
      .execute();

    return c.body(null, 204);
  });

  return app;
}
