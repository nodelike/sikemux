import { createHash } from "node:crypto";
import type {
  PushReminder,
  PushReminderAckResult,
  PushReminderCancelResult,
  PushReminderStatus,
} from "@sikemux/protocol";
import { Hono } from "hono";
import { sql, type Kysely, type Transaction } from "kysely";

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
import type { Pusher, UserAlertResult } from "../push/send.ts";
import { computeNextFireAt, isValidTimeZone, parseCron } from "./schedule.ts";

const TRIGGER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const DEVICE_KEY_RE = /^[0-9a-f]{64}$/;
const EVERY_CRON_RE = /^@every:(\d+)s$/;
export const MIN_EVERY_SECONDS = 3600;
const MAX_EVERY_SECONDS = 31_622_400;

const MAX_TITLE_LENGTH = 160;
const MAX_BODY_LENGTH = 512;
const FALLBACK_TITLE = "Reminder";
const FALLBACK_BODY = "Scheduled reminder on your host is due";

/** Grace window after `fire_at` before cloud push fires, giving an awake host time to ack locally. */
export const REMINDER_GRACE_MS = 20_000;
export const REMINDER_BATCH_SIZE = 50;
export const REMINDER_DISPATCH_CONCURRENCY = 12;
export const REMINDER_CLAIM_LEASE_MS = 30_000;
export const REMINDER_RETRY_BACKOFF_MS = 10_000;
export const REMINDER_DELIVERY_TIMEOUT_MS = 10_000;
export const REMINDER_MAX_ATTEMPTS = 2;
export const MAX_PENDING_REMINDERS_PER_USER = 200;
export const REMINDER_TERMINAL_RETENTION_MS = 7 * 24 * 60 * 60_000;
const REMINDER_PUSH_TTL_SECONDS = 3600;
const REMINDER_MAX_FUTURE_MS = 367 * 24 * 60 * 60_000;
const REMINDER_MAX_PAST_MS = 24 * 60 * 60_000;

const PEM_BLOCK_RE =
  /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g;
const URL_USERINFO_RE = /([a-zA-Z][a-zA-Z0-9+.-]*:\/\/)[^\s"'<>`/@]+@/g;
const URL_QUERY_RE =
  /([a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^\s"'<>`?#]+)[?#][^\s"'<>`]*/g;
const EMAIL_RE = /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g;
const AUTH_HEADER_RE =
  /\b(Bearer|Basic|SikemuxHost|SikemuxDevice)\s+[A-Za-z0-9._~+/=-]{8,}/gi;
const KNOWN_TOKEN_RE =
  /\b(?:sk-[A-Za-z0-9_-]{16,}|(?:sk|rk|pk)_(?:live|test)_[A-Za-z0-9_-]{6,}|whsec_[A-Za-z0-9_-]{6,}|[vV][aA][uU][lL][tT]:[A-Za-z0-9_.:/-]{2,}[A-Za-z0-9_]|gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|glpat-[A-Za-z0-9_-]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}|AIza[A-Za-z0-9_-]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16})\b/g;
const KV_SECRET_RE =
  /\b((?:[A-Za-z0-9_-]*[_-])?(?:token|api[_-]?key|apikey|secret[_-]?key|secret|password|passwd|passphrase|private[_-]?key|access[_-]?key|access[_-]?token|refresh[_-]?token|authorization|credential))["']?\s*[:=]\s*(?:"(?:[^"\\\r\n]|\\.)+"|'(?:[^'\\\r\n]|\\.)+'|[^\s&"',;}\])]+)/gi;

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
  lease_until: Date | null;
  attempts: number;
  created_at: Date;
  updated_at: Date;
}

/** Defense-in-depth scrubbing for emails, URL credentials/queries, and secret tokens/assignments. */
export function scrubReminderText(
  raw: string,
  maxLength: number,
  fallback: string,
): string {
  const scrubbed = raw
    .replace(PEM_BLOCK_RE, "<private-key>")
    .replace(URL_USERINFO_RE, "$1")
    .replace(URL_QUERY_RE, "$1")
    .replace(EMAIL_RE, "<email>")
    .replace(AUTH_HEADER_RE, "$1 <redacted>")
    .replace(KNOWN_TOKEN_RE, "<token>")
    .replace(KV_SECRET_RE, "$1=<redacted>")
    .trim();
  if (!scrubbed) return fallback;
  const clamped = [...scrubbed].slice(0, maxLength).join("").trim();
  return clamped || fallback;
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

/**
 * Validates a 5-field cron expression or `@every:<seconds>s` interval expression.
 * Enforces an hourly-or-slower recurrence floor (`>= 3600s` for `@every`, single minute for cron).
 */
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
  const parsed = parseCron(trimmed);
  if (!parsed) {
    return `Invalid cronExpr: ${trimmed}`;
  }
  if (parsed.minutes.size > 1) {
    return "cronExpr must fire at most once per hour (specify a single minute value).";
  }
  return null;
}

/**
 * Computes the next UTC epoch ms strictly after `afterMs` for a recurring push reminder.
 * When `anchorMs` is provided, `@every:<seconds>s` schedules advance on exact multiples of
 * `periodMs` from `anchorMs` so delayed fires and acks never drift or break `dedup_key` parity.
 */
export function computeNextReminderFireAt(
  cronExpr: string,
  timezone: string,
  afterMs: number,
  anchorMs?: number,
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
    const periodMs = seconds * 1000;
    const anchor = anchorMs ?? afterMs;
    if (afterMs < anchor) {
      return anchor + periodMs;
    }
    const steps = Math.floor((afterMs - anchor) / periodMs) + 1;
    return anchor + steps * periodMs;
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

async function upsertNextRecurringSlot(
  trx: Transaction<Tables>,
  source: Pick<
    PushReminderRow,
    | "user_id"
    | "host_id"
    | "trigger_id"
    | "title"
    | "body"
    | "cron_expr"
    | "timezone"
  >,
  nextAt: Date,
  nextDedupKey: string,
  now: Date,
): Promise<PushReminderRow | undefined> {
  return trx
    .insertInto("push_reminders")
    .values({
      user_id: source.user_id,
      host_id: source.host_id,
      trigger_id: source.trigger_id,
      title: source.title,
      body: source.body,
      fire_at: nextAt,
      cron_expr: source.cron_expr,
      timezone: source.timezone,
      status: "pending",
      dedup_key: nextDedupKey,
      lease_until: null,
      attempts: 0,
      updated_at: now,
    })
    .onConflict((oc) =>
      oc
        .columns(["user_id", "dedup_key"])
        .doUpdateSet({
          title: source.title,
          body: source.body,
          fire_at: nextAt,
          cron_expr: source.cron_expr,
          timezone: source.timezone,
          status: "pending",
          lease_until: null,
          attempts: 0,
          updated_at: now,
        })
        .where("push_reminders.status", "=", "cancelled")
        .where("push_reminders.host_id", "=", source.host_id)
        .where("push_reminders.trigger_id", "=", source.trigger_id),
    )
    .returningAll()
    .executeTakeFirst();
}

async function rearmAfterFire(
  trx: Transaction<Tables>,
  row: PushReminderRow,
  now: Date,
): Promise<boolean> {
  if (!row.cron_expr) return false;
  const anchorMs = new Date(row.fire_at).getTime();
  const nextMs = computeNextReminderFireAt(
    row.cron_expr,
    row.timezone,
    Math.max(anchorMs, now.getTime()),
    anchorMs,
  );
  if (nextMs === null) return false;
  const nextDedupKey = defaultReminderDedupKey(
    row.host_id,
    row.trigger_id,
    nextMs,
  );
  const inserted = await upsertNextRecurringSlot(
    trx,
    row,
    new Date(nextMs),
    nextDedupKey,
    now,
  );
  return inserted !== undefined;
}

class DeliveryTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`push reminder delivery timed out after ${timeoutMs}ms`);
  }
}

async function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () => reject(new DeliveryTimeoutError(timeoutMs)),
          timeoutMs,
        );
        timer.unref();
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

async function runBounded<T>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T) => Promise<void>,
): Promise<void> {
  let cursor = 0;
  const count = Math.min(Math.max(1, concurrency), items.length);
  await Promise.all(
    Array.from({ length: count }, async () => {
      for (;;) {
        const index = cursor;
        cursor += 1;
        if (index >= items.length) return;
        const item = items[index];
        if (item === undefined) return;
        await worker(item);
      }
    }),
  );
}

export interface DispatchPushRemindersOptions {
  now?: Date;
  graceMs?: number;
  batchSize?: number;
  concurrency?: number;
  deliveryTimeoutMs?: number;
  leaseMs?: number;
  retryBackoffMs?: number;
  maxAttempts?: number;
}

export interface DispatchPushRemindersResult {
  claimed: number;
  pushed: number;
  devicesSent: number;
  devicesFailed: number;
  rearmed: number;
}

/**
 * Atomically leases due `pending` push reminders for active (non-deleted, non-frozen) users whose
 * grace window has elapsed (`FOR UPDATE OF push_reminders SKIP LOCKED`), delivers alerts with
 * bounded concurrency and a tight per-reminder timeout, retries transient failures up to
 * `maxAttempts`, and marks `fired` + re-arms recurring schedules once delivery settles.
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
  const concurrency = Math.max(
    1,
    opts?.concurrency ?? REMINDER_DISPATCH_CONCURRENCY,
  );
  const deliveryTimeoutMs = Math.max(
    1,
    opts?.deliveryTimeoutMs ?? REMINDER_DELIVERY_TIMEOUT_MS,
  );
  const leaseMs = Math.max(1, opts?.leaseMs ?? REMINDER_CLAIM_LEASE_MS);
  const retryBackoffMs = Math.max(
    0,
    opts?.retryBackoffMs ?? REMINDER_RETRY_BACKOFF_MS,
  );
  const maxAttempts = Math.max(1, opts?.maxAttempts ?? REMINDER_MAX_ATTEMPTS);
  const cutoff = new Date(now.getTime() - graceMs);
  const leaseUntil = new Date(now.getTime() + leaseMs);

  const { leased, exhaustedRearmed } = await db
    .transaction()
    .execute(async (trx) => {
      const due = await trx
        .selectFrom("push_reminders")
        .innerJoin("users", "users.id", "push_reminders.user_id")
        .selectAll("push_reminders")
        .where("push_reminders.status", "=", "pending")
        .where("push_reminders.fire_at", "<=", cutoff)
        .where((eb) =>
          eb.or([
            eb("push_reminders.lease_until", "is", null),
            eb("push_reminders.lease_until", "<=", now),
          ]),
        )
        .where("users.deleted_at", "is", null)
        .where("users.frozen_at", "is", null)
        .orderBy("push_reminders.fire_at", "asc")
        .orderBy("push_reminders.id", "asc")
        .limit(batchSize)
        .modifyEnd(sql`for update of push_reminders skip locked`)
        .execute();

      if (due.length === 0) {
        return { leased: [] as PushReminderRow[], exhaustedRearmed: 0 };
      }

      const exhaustedIds: string[] = [];
      const claimIds: string[] = [];
      for (const row of due) {
        if (row.attempts >= maxAttempts) {
          exhaustedIds.push(row.id);
        } else {
          claimIds.push(row.id);
        }
      }

      let exhaustedRearmedCount = 0;
      if (exhaustedIds.length > 0) {
        const finalized = await trx
          .updateTable("push_reminders")
          .set({ status: "fired", lease_until: null, updated_at: now })
          .where("id", "in", exhaustedIds)
          .where("status", "=", "pending")
          .returningAll()
          .execute();
        for (const row of finalized) {
          if (await rearmAfterFire(trx, row, now)) {
            exhaustedRearmedCount += 1;
          }
        }
      }

      if (claimIds.length === 0) {
        return {
          leased: [] as PushReminderRow[],
          exhaustedRearmed: exhaustedRearmedCount,
        };
      }

      const updated = await trx
        .updateTable("push_reminders")
        .set({
          lease_until: leaseUntil,
          attempts: sql<number>`attempts + 1`,
          updated_at: now,
        })
        .where("id", "in", claimIds)
        .where("status", "=", "pending")
        .where((eb) =>
          eb.or([eb("lease_until", "is", null), eb("lease_until", "<=", now)]),
        )
        .returningAll()
        .execute();

      return { leased: updated, exhaustedRearmed: exhaustedRearmedCount };
    });

  let pushed = 0;
  let devicesSent = 0;
  let devicesFailed = 0;
  let rearmed = exhaustedRearmed;

  await runBounded(leased, concurrency, async (row) => {
    let result: UserAlertResult | null = null;
    let deliveryError: unknown = null;
    try {
      result = await withTimeout(
        pusher.sendUserAlert({
          userId: row.user_id,
          collapseId: reminderCollapseId(row.dedup_key),
          title: scrubReminderText(row.title, MAX_TITLE_LENGTH, FALLBACK_TITLE),
          body: scrubReminderText(row.body, MAX_BODY_LENGTH, FALLBACK_BODY),
          ttlSeconds: REMINDER_PUSH_TTL_SECONDS,
          giveUpMs: deliveryTimeoutMs,
        }),
        deliveryTimeoutMs,
      );
      if (result.sent > 0) pushed += 1;
      devicesSent += result.sent;
      devicesFailed += result.failed;
    } catch (error) {
      deliveryError = error;
      devicesFailed += 1;
      log.error(
        {
          err: error,
          reminderId: row.id,
          triggerId: row.trigger_id,
          attempts: row.attempts,
        },
        "failed to deliver server push reminder",
      );
    }

    const transientFailure =
      deliveryError !== null ||
      (result !== null && result.sent === 0 && result.failed > 0);
    const finishNow = opts?.now ?? new Date();

    if (transientFailure && row.attempts < maxAttempts) {
      const retryAt = new Date(finishNow.getTime() + retryBackoffMs);
      await db
        .updateTable("push_reminders")
        .set({ lease_until: retryAt, updated_at: finishNow })
        .where("id", "=", row.id)
        .where("status", "=", "pending")
        .execute();
      return;
    }

    const didRearm = await db.transaction().execute(async (trx) => {
      const finalized = await trx
        .updateTable("push_reminders")
        .set({ status: "fired", lease_until: null, updated_at: finishNow })
        .where("id", "=", row.id)
        .where("status", "=", "pending")
        .returningAll()
        .executeTakeFirst();
      if (!finalized) return false;
      return rearmAfterFire(trx, finalized, finishNow);
    });
    if (didRearm) rearmed += 1;
  });

  if (leased.length > 0 || exhaustedRearmed > 0) {
    log.info(
      {
        claimed: leased.length,
        pushed,
        devicesSent,
        devicesFailed,
        rearmed,
      },
      "dispatched due push reminders",
    );
  }

  return {
    claimed: leased.length,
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
    if (!input.title.trim() || !input.body.trim()) {
      throw badRequest("title and body must not be blank.");
    }
    const title = scrubReminderText(
      input.title,
      MAX_TITLE_LENGTH,
      FALLBACK_TITLE,
    );
    const body = scrubReminderText(input.body, MAX_BODY_LENGTH, FALLBACK_BODY);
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
          .set({ status: "cancelled", lease_until: null, updated_at: now })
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
        const fireAtChanged =
          new Date(existing.fire_at).getTime() !== fireAt.getTime();
        const resetLease = existing.status !== "pending" || fireAtChanged;
        const updated = await trx
          .updateTable("push_reminders")
          .set({
            title,
            body,
            fire_at: fireAt,
            cron_expr: cronExpr,
            timezone,
            status: "pending",
            lease_until: resetLease ? null : existing.lease_until,
            attempts: resetLease ? 0 : existing.attempts,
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
        .set({ status: "cancelled", lease_until: null, updated_at: now })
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
          lease_until: null,
          attempts: 0,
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
          .set({ status: "acked_by_host", lease_until: null, updated_at: now })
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
          const anchorMs = new Date(acked.fire_at).getTime();
          const nextMs = computeNextReminderFireAt(
            acked.cron_expr,
            acked.timezone,
            Math.max(anchorMs, now.getTime()),
            anchorMs,
          );
          if (nextMs !== null) nextAt = new Date(nextMs);
        }

        if (nextAt) {
          const nextDedupKey =
            input.nextDedupKey ??
            defaultReminderDedupKey(hostId, triggerId, nextAt.getTime());
          nextRow = await upsertNextRecurringSlot(
            trx,
            acked,
            nextAt,
            nextDedupKey,
            now,
          );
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
      .set({ status: "cancelled", lease_until: null, updated_at: now })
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
      .set({ status: "cancelled", lease_until: null, updated_at: now })
      .where("user_id", "=", identity.userId)
      .where("host_id", "=", hostId)
      .where("trigger_id", "=", triggerId)
      .where("status", "=", "pending")
      .execute();

    return c.body(null, 204);
  });

  return app;
}
