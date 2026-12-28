import type {
  ScopeTrigger,
  ScopeTriggerList,
  TriggerKind,
  TriggerMisfirePolicy,
  TriggerScheduleSpec,
  TriggerTargetKind,
} from "@sikemux/protocol";
import { Hono } from "hono";
import { sql } from "kysely";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import { isAuthorizedScope } from "../hooks/routes.ts";
import { ApiFailure, badRequest, notFound, readBody } from "../http.ts";
import { perUser } from "../limits.ts";
import {
  computeNextFireAt,
  isScheduledKind,
  validateScheduleSpec,
} from "./schedule.ts";
import { pollerLeaseRoutes } from "./leases.ts";
import { pushReminderRoutes } from "./reminders.ts";
import { TRIGGER_OPTIONS } from "./ticker.ts";

const TRIGGER_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;
const MAX_SEALED_BYTES = 96 * 1024;

function normalizeCapabilities(caps: readonly string[] | undefined): string[] {
  if (!caps || caps.length === 0) return [];
  return [...new Set(caps)];
}

function decodeSealedSpec(b64: string): Buffer {
  const buf = Buffer.from(b64, "base64");
  if (buf.length < 16 || buf.length > MAX_SEALED_BYTES) {
    throw badRequest(
      "sealedSpec must be valid base64 between 16 and 98304 bytes.",
    );
  }
  return buf;
}

function toWireTrigger(row: {
  trigger_id: string;
  scope_id: string;
  kind: TriggerKind;
  schedule_spec: unknown;
  timezone: string;
  next_fire_at: Date | null;
  misfire_policy: TriggerMisfirePolicy;
  required_capabilities: string[];
  preferred_host_key: string | null;
  target_kind: TriggerTargetKind;
  epoch: number;
  sealed_spec: Buffer;
  enabled: boolean;
  paused_reason: string | null;
  updated_at: Date;
  deleted_at: Date | null;
}): ScopeTrigger {
  return {
    triggerId: row.trigger_id,
    scopeId: row.scope_id,
    kind: row.kind,
    scheduleSpec: (row.schedule_spec ?? {}) as TriggerScheduleSpec,
    timezone: row.timezone,
    nextFireAt: row.next_fire_at
      ? new Date(row.next_fire_at).toISOString()
      : null,
    misfirePolicy: row.misfire_policy,
    requiredCapabilities: row.required_capabilities ?? [],
    preferredHostKey: row.preferred_host_key,
    targetKind: row.target_kind,
    epoch: row.epoch,
    sealedSpec: Buffer.from(row.sealed_spec).toString("base64"),
    enabled: row.enabled,
    pausedReason: row.paused_reason,
    updatedAt: new Date(row.updated_at).toISOString(),
    deletedAt: row.deleted_at ? new Date(row.deleted_at).toISOString() : null,
  };
}

/**
 * Authenticated CRUD & sync endpoints for Class B cloud-synced triggers (`/v1/triggers`).
 * Scope-agnostic (`personal:*`, `org:*`, `space:*`, `project:*`): server stores only cleartext
 * schedule/routing metadata and the opaque E2EE `sealed_spec` ciphertext.
 */
export function triggerRoutes({
  database: { db },
  verifier,
  limiter,
  hookHosts: hosts,
}: Pick<Services, "database" | "verifier" | "limiter" | "hookHosts">) {
  const authed = requireIdentity(verifier, db, {
    accept: ["host", "device", "session"],
  });
  const app = new Hono<AuthEnv>();

  app.route("/leases", pollerLeaseRoutes({ db, verifier, limiter }));
  app.route("/reminders", pushReminderRoutes({ db, verifier, limiter }));

  app.use(authed, perUser(limiter, "triggers", 240));

  app.get("/", async (c) => {
    const userId = c.get("identity").userId;
    const scopeId = c.req.query("scopeId")?.trim() ?? "";
    if (!scopeId) throw badRequest("Missing required scopeId query parameter.");
    const allowed = await isAuthorizedScope(db, scopeId, userId);
    if (!allowed) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }
    const includeDeleted = c.req.query("includeDeleted") === "true";
    const rows = await db
      .selectFrom("scope_triggers")
      .selectAll()
      .where("scope_id", "=", scopeId)
      .$if(!includeDeleted, (q) => q.where("deleted_at", "is", null))
      .orderBy("updated_at", "desc")
      .execute();

    const body: ScopeTriggerList = {
      triggers: rows.map(toWireTrigger),
    };
    return c.json(body, 200);
  });

  app.get("/:triggerId", async (c) => {
    const userId = c.get("identity").userId;
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId))
      throw notFound("No trigger has this id.");
    const row = await db
      .selectFrom("scope_triggers")
      .selectAll()
      .where("trigger_id", "=", triggerId)
      .executeTakeFirst();
    if (!row || !(await isAuthorizedScope(db, row.scope_id, userId))) {
      throw notFound("No trigger has this id.");
    }
    return c.json(toWireTrigger(row), 200);
  });

  app.put("/:triggerId", async (c) => {
    const userId = c.get("identity").userId;
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId)) {
      throw badRequest("Invalid triggerId format.");
    }
    const input = await readBody(c, "ScopeTriggerPut");
    const allowed = await isAuthorizedScope(db, input.scopeId, userId);
    if (!allowed) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }
    const scheduleError = validateScheduleSpec(
      input.kind,
      input.scheduleSpec,
      input.timezone,
    );
    if (scheduleError) throw badRequest(scheduleError);

    const sealedBuf = decodeSealedSpec(input.sealedSpec);
    const enabled = input.enabled ?? true;
    const misfirePolicy = input.misfirePolicy ?? "fire_once";
    const requiredCaps = normalizeCapabilities(input.requiredCapabilities);
    const preferredHostKey = input.preferredHostKey ?? null;

    if (preferredHostKey) {
      const device = await db
        .selectFrom("devices")
        .select("key")
        .where("key", "=", preferredHostKey)
        .executeTakeFirst();
      if (!device) {
        throw badRequest("preferredHostKey does not match a registered host.");
      }
    }

    const now = new Date();
    const nextFireAtMs =
      enabled && isScheduledKind(input.kind)
        ? computeNextFireAt(
            input.kind,
            input.scheduleSpec,
            input.timezone,
            now.getTime(),
            true,
          )
        : null;

    const { row, created } = await db.transaction().execute(async (trx) => {
      await sql`select pg_advisory_xact_lock(hashtext(${`triggers:${input.scopeId}`}))`.execute(
        trx,
      );
      const existing = await trx
        .selectFrom("scope_triggers")
        .select(["trigger_id", "scope_id"])
        .where("trigger_id", "=", triggerId)
        .executeTakeFirst();

      if (existing) {
        if (existing.scope_id !== input.scopeId) {
          throw new ApiFailure(
            409,
            "conflict",
            "A trigger with this id already exists in another scope.",
          );
        }
        const updated = await trx
          .updateTable("scope_triggers")
          .set({
            kind: input.kind,
            schedule_spec: JSON.stringify(input.scheduleSpec),
            timezone: input.timezone,
            next_fire_at: nextFireAtMs !== null ? new Date(nextFireAtMs) : null,
            misfire_policy: misfirePolicy,
            required_capabilities: requiredCaps,
            preferred_host_key: preferredHostKey,
            target_kind: input.targetKind,
            epoch: input.epoch,
            sealed_spec: sealedBuf,
            enabled,
            paused_reason: input.pausedReason ?? null,
            updated_at: now,
            deleted_at: null,
          })
          .where("trigger_id", "=", triggerId)
          .returningAll()
          .executeTakeFirstOrThrow();
        return { row: updated, created: false };
      }

      const activeCount = await trx
        .selectFrom("scope_triggers")
        .select((eb) => eb.fn.countAll<string>().as("count"))
        .where("scope_id", "=", input.scopeId)
        .where("deleted_at", "is", null)
        .executeTakeFirstOrThrow();
      if (Number(activeCount.count) >= TRIGGER_OPTIONS.maxTriggersPerScope) {
        throw new ApiFailure(
          409,
          "conflict",
          `A scope may have at most ${TRIGGER_OPTIONS.maxTriggersPerScope} active triggers.`,
        );
      }

      const inserted = await trx
        .insertInto("scope_triggers")
        .values({
          trigger_id: triggerId,
          scope_id: input.scopeId,
          user_id: userId,
          kind: input.kind,
          schedule_spec: JSON.stringify(input.scheduleSpec),
          timezone: input.timezone,
          next_fire_at: nextFireAtMs !== null ? new Date(nextFireAtMs) : null,
          misfire_policy: misfirePolicy,
          required_capabilities: requiredCaps,
          preferred_host_key: preferredHostKey,
          target_kind: input.targetKind,
          epoch: input.epoch,
          sealed_spec: sealedBuf,
          enabled,
          paused_reason: input.pausedReason ?? null,
          updated_at: now,
        })
        .returningAll()
        .executeTakeFirstOrThrow();
      return { row: inserted, created: true };
    });

    return c.json(toWireTrigger(row), created ? 201 : 200);
  });

  app.patch("/:triggerId", async (c) => {
    const userId = c.get("identity").userId;
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId))
      throw notFound("No trigger has this id.");
    const patch = await readBody(c, "ScopeTriggerPatch");

    const existing = await db
      .selectFrom("scope_triggers")
      .selectAll()
      .where("trigger_id", "=", triggerId)
      .where("deleted_at", "is", null)
      .executeTakeFirst();
    if (
      !existing ||
      !(await isAuthorizedScope(db, existing.scope_id, userId))
    ) {
      throw notFound("No trigger has this id.");
    }

    const nextSpec =
      patch.scheduleSpec ??
      ((existing.schedule_spec ?? {}) as TriggerScheduleSpec);
    const nextTz = patch.timezone ?? existing.timezone;
    const scheduleError = validateScheduleSpec(existing.kind, nextSpec, nextTz);
    if (scheduleError) throw badRequest(scheduleError);

    const nextPreferredHostKey = patch.clearPreferredHostKey
      ? null
      : patch.preferredHostKey !== undefined
        ? patch.preferredHostKey
        : existing.preferred_host_key;

    if (
      nextPreferredHostKey &&
      nextPreferredHostKey !== existing.preferred_host_key
    ) {
      const device = await db
        .selectFrom("devices")
        .select("key")
        .where("key", "=", nextPreferredHostKey)
        .executeTakeFirst();
      if (!device) {
        throw badRequest("preferredHostKey does not match a registered host.");
      }
    }

    const nextSealedBuf =
      patch.sealedSpec !== undefined
        ? decodeSealedSpec(patch.sealedSpec)
        : existing.sealed_spec;
    const nextEnabled = patch.enabled ?? existing.enabled;
    const nextPausedReason = patch.clearPausedReason
      ? null
      : patch.pausedReason !== undefined
        ? patch.pausedReason
        : existing.paused_reason;

    const now = new Date();
    const shouldRecompute =
      patch.scheduleSpec !== undefined ||
      patch.timezone !== undefined ||
      patch.enabled !== undefined;
    let nextFireAt = existing.next_fire_at;
    if (shouldRecompute) {
      if (nextEnabled && isScheduledKind(existing.kind)) {
        const ms = computeNextFireAt(
          existing.kind,
          nextSpec,
          nextTz,
          now.getTime(),
          true,
        );
        nextFireAt = ms !== null ? new Date(ms) : null;
      } else {
        nextFireAt = null;
      }
    }

    const updated = await db
      .updateTable("scope_triggers")
      .set({
        schedule_spec: JSON.stringify(nextSpec),
        timezone: nextTz,
        next_fire_at: nextFireAt,
        misfire_policy: patch.misfirePolicy ?? existing.misfire_policy,
        required_capabilities:
          patch.requiredCapabilities !== undefined
            ? normalizeCapabilities(patch.requiredCapabilities)
            : existing.required_capabilities,
        preferred_host_key: nextPreferredHostKey,
        target_kind: patch.targetKind ?? existing.target_kind,
        epoch: patch.epoch ?? existing.epoch,
        sealed_spec: nextSealedBuf,
        enabled: nextEnabled,
        paused_reason: nextPausedReason,
        updated_at: now,
      })
      .where("trigger_id", "=", triggerId)
      .returningAll()
      .executeTakeFirstOrThrow();

    return c.json(toWireTrigger(updated), 200);
  });

  app.delete("/:triggerId", async (c) => {
    const userId = c.get("identity").userId;
    const triggerId = c.req.param("triggerId");
    if (!TRIGGER_ID_RE.test(triggerId)) return c.body(null, 204);

    const existing = await db
      .selectFrom("scope_triggers")
      .select(["trigger_id", "scope_id"])
      .where("trigger_id", "=", triggerId)
      .where("deleted_at", "is", null)
      .executeTakeFirst();
    if (!existing) return c.body(null, 204);
    if (!(await isAuthorizedScope(db, existing.scope_id, userId))) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }

    const now = new Date();
    await db.transaction().execute(async (trx) => {
      await trx
        .updateTable("scope_triggers")
        .set({
          enabled: false,
          next_fire_at: null,
          deleted_at: now,
          updated_at: now,
        })
        .where("trigger_id", "=", triggerId)
        .execute();
      await trx
        .deleteFrom("trigger_deliveries")
        .where("trigger_id", "=", triggerId)
        .where("status", "in", ["queued", "waiting_capability"])
        .execute();
    });

    const hostKey = c.get("identity").deviceKey;
    if (hostKey) hosts.checkIdle(hostKey);
    return c.body(null, 204);
  });

  return app;
}
