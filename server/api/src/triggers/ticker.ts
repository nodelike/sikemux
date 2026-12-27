import type {
  TriggerScheduleSpec,
  TriggerWaitingCapability,
} from "@sikemux/protocol";
import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { HookHosts } from "../hooks/hosts.ts";
import type { Logger } from "../log.ts";
import {
  DEFAULT_MAX_CATCH_UP,
  DEFAULT_SKIP_GRACE_MS,
  evaluateMisfire,
  scheduleIdempotencyKey,
} from "./schedule.ts";

export interface TriggerTickerOptions {
  batchSize: number;
  deliveryTtlMs: number;
  waitingNotifyCooldownMs: number;
  maxCatchUp: number;
  skipGraceMs: number;
  maxTriggersPerScope: number;
}

export const TRIGGER_OPTIONS: TriggerTickerOptions = {
  batchSize: 50,
  deliveryTtlMs: 24 * 60 * 60_000,
  waitingNotifyCooldownMs: 15 * 60_000,
  maxCatchUp: DEFAULT_MAX_CATCH_UP,
  skipGraceMs: DEFAULT_SKIP_GRACE_MS,
  maxTriggersPerScope: 500,
};

export interface TickRunOptions {
  now?: Date;
  batchSize?: number;
  deliveryTtlMs?: number;
  waitingNotifyCooldownMs?: number;
  maxCatchUp?: number;
  skipGraceMs?: number;
}

export interface TickResult {
  processedTriggers: number;
  enqueuedDeliveries: number;
  waitingDeliveries: number;
  notifiedWaiting: number;
}

interface QueuedWake {
  scopeId: string;
  preferredHostKey: string | null;
  requiredCapabilities: string[];
}

/**
 * Stateless cloud schedule ticker. Uses `FOR UPDATE SKIP LOCKED` so multiple API pods can run
 * concurrently without double-firing; advances `next_fire_at` and inserts deterministic
 * `trigger_deliveries` (`ON CONFLICT DO NOTHING`) inside the same Postgres transaction.
 */
export async function tickScopeTriggers(
  db: Kysely<Tables>,
  hosts: HookHosts,
  log: Logger,
  opts?: TickRunOptions,
): Promise<TickResult> {
  const now = opts?.now ?? new Date();
  const nowMs = now.getTime();
  const batchSize = opts?.batchSize ?? TRIGGER_OPTIONS.batchSize;
  const deliveryTtlMs = opts?.deliveryTtlMs ?? TRIGGER_OPTIONS.deliveryTtlMs;
  const maxCatchUp = opts?.maxCatchUp ?? TRIGGER_OPTIONS.maxCatchUp;
  const skipGraceMs = opts?.skipGraceMs ?? TRIGGER_OPTIONS.skipGraceMs;

  const { processedTriggers, enqueuedDeliveries, waitingDeliveries, wakes } =
    await db.transaction().execute(async (trx) => {
      const due = await trx
        .selectFrom("scope_triggers")
        .select([
          "trigger_id",
          "scope_id",
          "kind",
          "schedule_spec",
          "timezone",
          "next_fire_at",
          "misfire_policy",
          "required_capabilities",
          "preferred_host_key",
        ])
        .where("deleted_at", "is", null)
        .where("enabled", "=", true)
        .where("next_fire_at", "is not", null)
        .where("next_fire_at", "<=", now)
        .orderBy("next_fire_at", "asc")
        .limit(batchSize)
        .modifyEnd(sql`for update skip locked`)
        .execute();

      let enqueued = 0;
      let waiting = 0;
      const wakeList: QueuedWake[] = [];

      for (const row of due) {
        if (!row.next_fire_at) continue;
        const spec = (row.schedule_spec ?? {}) as TriggerScheduleSpec;
        const evalResult = evaluateMisfire(
          {
            kind: row.kind,
            scheduleSpec: spec,
            timezone: row.timezone,
            misfirePolicy: row.misfire_policy,
            nextFireAtMs: new Date(row.next_fire_at).getTime(),
          },
          nowMs,
          { maxCatchUp, skipGraceMs },
        );

        const requiredCaps = row.required_capabilities ?? [];
        const hasCapable = hosts.hasCapableHost(row.scope_id, requiredCaps);

        for (const dueMs of evalResult.dueSlotsMs) {
          const idemKey = scheduleIdempotencyKey(row.trigger_id, dueMs);
          const status = hasCapable ? "queued" : "waiting_capability";
          const inserted = await trx
            .insertInto("trigger_deliveries")
            .values({
              trigger_id: row.trigger_id,
              scope_id: row.scope_id,
              idempotency_key: idemKey,
              due_at: new Date(dueMs),
              status,
              required_capabilities: requiredCaps,
              preferred_host_key: row.preferred_host_key,
              retry_at: now,
              expires_at: new Date(nowMs + deliveryTtlMs),
            })
            .onConflict((oc) =>
              oc.columns(["trigger_id", "idempotency_key"]).doNothing(),
            )
            .returning(["id", "status"])
            .executeTakeFirst();

          if (inserted) {
            if (inserted.status === "queued") {
              enqueued++;
              wakeList.push({
                scopeId: row.scope_id,
                preferredHostKey: row.preferred_host_key,
                requiredCapabilities: requiredCaps,
              });
            } else {
              waiting++;
            }
          }
        }

        await trx
          .updateTable("scope_triggers")
          .set({
            next_fire_at:
              evalResult.nextFireAtMs !== null
                ? new Date(evalResult.nextFireAtMs)
                : null,
            enabled: evalResult.disableAfter ? false : true,
            updated_at: now,
          })
          .where("trigger_id", "=", row.trigger_id)
          .execute();
      }

      return {
        processedTriggers: due.length,
        enqueuedDeliveries: enqueued,
        waitingDeliveries: waiting,
        wakes: wakeList,
      };
    });

  for (const wake of wakes) {
    hosts.wakeScope(
      wake.scopeId,
      wake.preferredHostKey,
      wake.requiredCapabilities,
    );
  }

  const notifiedWaiting = await notifyWaitingCapabilities(db, hosts, log, {
    now,
    waitingNotifyCooldownMs:
      opts?.waitingNotifyCooldownMs ?? TRIGGER_OPTIONS.waitingNotifyCooldownMs,
  });

  if (processedTriggers > 0 || notifiedWaiting > 0) {
    log.debug(
      {
        processedTriggers,
        enqueuedDeliveries,
        waitingDeliveries,
        notifiedWaiting,
      },
      "scope trigger tick completed",
    );
  }

  return {
    processedTriggers,
    enqueuedDeliveries,
    waitingDeliveries,
    notifiedWaiting,
  };
}

/**
 * Emits rate-limited `trigger_waiting_capability` notifications for due deliveries that have no
 * online capable host in their scope, and wakes any that now have a capable host online.
 */
export async function notifyWaitingCapabilities(
  db: Kysely<Tables>,
  hosts: HookHosts,
  log: Logger,
  opts?: { now?: Date; waitingNotifyCooldownMs?: number },
): Promise<number> {
  const now = opts?.now ?? new Date();
  const cooldownMs =
    opts?.waitingNotifyCooldownMs ?? TRIGGER_OPTIONS.waitingNotifyCooldownMs;
  const cooldownCutoff = new Date(now.getTime() - cooldownMs);

  const { notifications, wakes } = await db
    .transaction()
    .execute(async (trx) => {
      const waitingRows = await trx
        .selectFrom("trigger_deliveries")
        .select([
          "id",
          "trigger_id",
          "scope_id",
          "due_at",
          "required_capabilities",
          "preferred_host_key",
        ])
        .where("status", "=", "waiting_capability")
        .where("expires_at", ">", now)
        .where((eb) =>
          eb.or([
            eb("waiting_notified_at", "is", null),
            eb("waiting_notified_at", "<=", cooldownCutoff),
          ]),
        )
        .orderBy("due_at", "asc")
        .limit(100)
        .modifyEnd(sql`for update skip locked`)
        .execute();

      const toNotify: Array<{
        id: string;
        scopeId: string;
        message: TriggerWaitingCapability;
      }> = [];
      const toWake: QueuedWake[] = [];
      const promotedIds: string[] = [];
      const notifiedIds: string[] = [];

      for (const row of waitingRows) {
        const caps = row.required_capabilities ?? [];
        if (hosts.hasCapableHost(row.scope_id, caps)) {
          promotedIds.push(row.id);
          toWake.push({
            scopeId: row.scope_id,
            preferredHostKey: row.preferred_host_key,
            requiredCapabilities: caps,
          });
          continue;
        }
        if (!hosts.hasOnlineHostInScope(row.scope_id)) continue;
        notifiedIds.push(row.id);
        toNotify.push({
          id: row.id,
          scopeId: row.scope_id,
          message: {
            type: "trigger_waiting_capability",
            id: row.id,
            triggerId: row.trigger_id,
            scopeId: row.scope_id,
            dueAt: new Date(row.due_at).toISOString(),
            requiredCapabilities: caps,
          },
        });
      }

      if (promotedIds.length > 0) {
        await trx
          .updateTable("trigger_deliveries")
          .set({ status: "queued", retry_at: now })
          .where("id", "in", promotedIds)
          .execute();
      }

      if (notifiedIds.length > 0) {
        await trx
          .updateTable("trigger_deliveries")
          .set({ waiting_notified_at: now })
          .where("id", "in", notifiedIds)
          .execute();
      }

      return { notifications: toNotify, wakes: toWake };
    });

  for (const wake of wakes) {
    hosts.wakeScope(
      wake.scopeId,
      wake.preferredHostKey,
      wake.requiredCapabilities,
    );
  }

  let sentCount = 0;
  for (const item of notifications) {
    const delivered = hosts.notifyScope(item.scopeId, item.message);
    if (delivered > 0) sentCount++;
  }

  if (sentCount > 0) {
    log.info(
      { waitingNotifications: sentCount },
      "notified scopes of triggers waiting on offline capabilities",
    );
  }
  return sentCount;
}

/** Reclaims expired trigger delivery leases and wakes failover hosts in affected scopes. */
export async function reclaimExpiredTriggerLeases(
  db: Kysely<Tables>,
  hosts: HookHosts,
  log: Logger,
  now: Date = new Date(),
): Promise<number> {
  const expired = await db
    .updateTable("trigger_deliveries")
    .set({
      status: "queued",
      lease_holder_host_key: null,
      lease_until: null,
      retry_at: now,
    })
    .where("status", "=", "leased")
    .where("lease_until", "<=", now)
    .returning(["id", "scope_id", "required_capabilities"])
    .execute();

  if (expired.length === 0) return 0;

  const waitingIds: string[] = [];
  const scopesToWake = new Set<string>();
  for (const row of expired) {
    if (hosts.hasCapableHost(row.scope_id, row.required_capabilities)) {
      scopesToWake.add(row.scope_id);
    } else {
      waitingIds.push(row.id);
    }
  }
  if (waitingIds.length > 0) {
    await db
      .updateTable("trigger_deliveries")
      .set({ status: "waiting_capability" })
      .where("id", "in", waitingIds)
      .where("status", "=", "queued")
      .execute();
  }
  for (const scopeId of scopesToWake) {
    hosts.wakeScope(scopeId);
  }
  log.info(
    { reclaimedLeases: expired.length },
    "reclaimed expired trigger delivery leases",
  );
  return expired.length;
}

/** Drops expired trigger deliveries and purges old soft-deleted trigger tombstones. */
export async function purgeTriggerDeliveries(
  db: Kysely<Tables>,
  log: Logger,
  now: Date = new Date(),
): Promise<void> {
  const dropped = await db
    .deleteFrom("trigger_deliveries")
    .where((eb) =>
      eb.or([
        eb("expires_at", "<", now),
        eb.and([
          eb("status", "=", "acked"),
          eb("acked_at", "<", new Date(now.getTime() - 7 * 24 * 60 * 60_000)),
        ]),
      ]),
    )
    .executeTakeFirst();
  if (dropped.numDeletedRows > 0n) {
    log.info(
      { deliveries: Number(dropped.numDeletedRows) },
      "dropped expired trigger deliveries",
    );
  }
}
