import type {
  PollerLease,
  PollerLeaseAcquireResult,
  PollerLeaseReleaseResult,
  PollerLeaseRenewResult,
} from "@sikemux/protocol";
import { Hono } from "hono";
import { sql, type Kysely } from "kysely";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import type { Tables } from "../db.ts";
import { isAuthorizedScope } from "../hooks/routes.ts";
import { ApiFailure, readBody } from "../http.ts";
import { perUser } from "../limits.ts";

export const DEFAULT_POLLER_LEASE_TTL_MS = 30_000;
const MIN_POLLER_LEASE_TTL_MS = 5_000;
const MAX_POLLER_LEASE_TTL_MS = 300_000;

interface PollerLeaseRow {
  scope_id: string;
  poller_key: string;
  holder_host_key: string | null;
  lease_until: Date;
  fencing_epoch: string | number;
  required_capabilities: string[];
  updated_at: Date;
}

function toWireLease(row: PollerLeaseRow): PollerLease {
  return {
    scopeId: row.scope_id,
    pollerKey: row.poller_key,
    holderHostKey: row.holder_host_key,
    leaseUntil: new Date(row.lease_until).toISOString(),
    fencingEpoch: Number(row.fencing_epoch),
    requiredCapabilities: row.required_capabilities ?? [],
    updatedAt: new Date(row.updated_at).toISOString(),
  };
}

function clampTtlMs(ttlMs: number | undefined): number {
  if (ttlMs === undefined) return DEFAULT_POLLER_LEASE_TTL_MS;
  return Math.min(
    MAX_POLLER_LEASE_TTL_MS,
    Math.max(MIN_POLLER_LEASE_TTL_MS, Math.floor(ttlMs)),
  );
}

function normalizeCapabilities(caps: readonly string[] | undefined): string[] {
  if (!caps || caps.length === 0) return [];
  return [...new Set(caps)];
}

function hasAllCapabilities(
  advertised: readonly string[],
  required: readonly string[],
): boolean {
  if (required.length === 0) return true;
  const set = new Set(advertised);
  return required.every((cap) => set.has(cap));
}

export interface AcquirePollerLeaseInput {
  scopeId: string;
  pollerKey: string;
  hostKey: string;
  ttlMs?: number | undefined;
  requiredCapabilities?: readonly string[] | undefined;
  hostCapabilities?: readonly string[] | undefined;
  now?: Date | undefined;
}

/**
 * Atomically acquires or takes over `(scope_id, poller_key)` in Postgres.
 * - Active lease held by another host: fails cleanly and returns the authoritative holder + epoch.
 * - Expired lease, released lease (`holder_host_key IS NULL`), or takeover by a different host:
 *   atomically bumps `fencing_epoch = fencing_epoch + 1` so any stale waking holder is fenced out.
 * - Re-acquire by the current unexpired holder: extends `lease_until` while preserving `fencing_epoch`.
 */
export async function acquirePollerLease(
  db: Kysely<Tables>,
  input: AcquirePollerLeaseInput,
): Promise<PollerLeaseAcquireResult> {
  const now = input.now ?? new Date();
  const ttlMs = clampTtlMs(input.ttlMs);
  const leaseUntil = new Date(now.getTime() + ttlMs);
  const requiredCaps = normalizeCapabilities(input.requiredCapabilities);

  if (
    requiredCaps.length > 0 &&
    input.hostCapabilities !== undefined &&
    !hasAllCapabilities(input.hostCapabilities, requiredCaps)
  ) {
    throw new ApiFailure(
      403,
      "forbidden",
      "Host lacks required capabilities for this poller lease.",
    );
  }

  return db.transaction().execute(async (trx) => {
    // Check existing required capabilities when the caller advertises host capabilities.
    if (input.hostCapabilities !== undefined) {
      const current = await trx
        .selectFrom("scope_poller_leases")
        .select("required_capabilities")
        .where("scope_id", "=", input.scopeId)
        .where("poller_key", "=", input.pollerKey)
        .executeTakeFirst();
      const existingReq = current?.required_capabilities ?? [];
      if (
        existingReq.length > 0 &&
        !hasAllCapabilities(input.hostCapabilities, existingReq)
      ) {
        throw new ApiFailure(
          403,
          "forbidden",
          "Host lacks required capabilities for this poller lease.",
        );
      }
    }

    const acquiredRow = await sql<PollerLeaseRow>`
      insert into scope_poller_leases (
        scope_id,
        poller_key,
        holder_host_key,
        lease_until,
        fencing_epoch,
        required_capabilities,
        updated_at
      )
      values (
        ${input.scopeId},
        ${input.pollerKey},
        ${input.hostKey},
        ${leaseUntil},
        1,
        ${requiredCaps}::text[],
        ${now}
      )
      on conflict (scope_id, poller_key) do update set
        holder_host_key = excluded.holder_host_key,
        lease_until = excluded.lease_until,
        fencing_epoch = case
          when scope_poller_leases.holder_host_key = excluded.holder_host_key
            and scope_poller_leases.lease_until > ${now}
          then scope_poller_leases.fencing_epoch
          else scope_poller_leases.fencing_epoch + 1
        end,
        required_capabilities = case
          when cardinality(excluded.required_capabilities) > 0
          then excluded.required_capabilities
          else scope_poller_leases.required_capabilities
        end,
        updated_at = ${now}
      where scope_poller_leases.holder_host_key is null
         or scope_poller_leases.holder_host_key = excluded.holder_host_key
         or scope_poller_leases.lease_until <= ${now}
      returning
        scope_id,
        poller_key,
        holder_host_key,
        lease_until,
        fencing_epoch,
        required_capabilities,
        updated_at
    `.execute(trx);

    const won = acquiredRow.rows[0];
    if (won) {
      return { acquired: true, lease: toWireLease(won) };
    }

    const existing = await trx
      .selectFrom("scope_poller_leases")
      .selectAll()
      .where("scope_id", "=", input.scopeId)
      .where("poller_key", "=", input.pollerKey)
      .executeTakeFirstOrThrow();

    return { acquired: false, lease: toWireLease(existing) };
  });
}

export interface RenewPollerLeaseInput {
  scopeId: string;
  pollerKey: string;
  hostKey: string;
  fencingEpoch: number;
  ttlMs?: number | undefined;
  now?: Date | undefined;
}

/**
 * Renews an active lease strictly when `(holder_host_key, fencing_epoch)` matches and the lease
 * has not expired. If another host took over (or the lease expired), returns `renewed: false`
 * along with the authoritative row so the stale host updates its local fencing watermark.
 */
export async function renewPollerLease(
  db: Kysely<Tables>,
  input: RenewPollerLeaseInput,
): Promise<PollerLeaseRenewResult> {
  const now = input.now ?? new Date();
  const ttlMs = clampTtlMs(input.ttlMs);
  const leaseUntil = new Date(now.getTime() + ttlMs);

  const renewed = await db
    .updateTable("scope_poller_leases")
    .set({
      lease_until: leaseUntil,
      updated_at: now,
    })
    .where("scope_id", "=", input.scopeId)
    .where("poller_key", "=", input.pollerKey)
    .where("holder_host_key", "=", input.hostKey)
    .where("fencing_epoch", "=", String(input.fencingEpoch))
    .where("lease_until", ">", now)
    .returningAll()
    .executeTakeFirst();

  if (renewed) {
    return { renewed: true, lease: toWireLease(renewed) };
  }

  const current = await db
    .selectFrom("scope_poller_leases")
    .selectAll()
    .where("scope_id", "=", input.scopeId)
    .where("poller_key", "=", input.pollerKey)
    .executeTakeFirst();

  return current
    ? { renewed: false, lease: toWireLease(current) }
    : { renewed: false };
}

export interface ReleasePollerLeaseInput {
  scopeId: string;
  pollerKey: string;
  hostKey: string;
  fencingEpoch: number;
  now?: Date | undefined;
}

/**
 * Voluntarily releases a held poller lease without decrementing `fencing_epoch`, allowing another
 * capable online host to take over immediately with `fencing_epoch + 1`.
 */
export async function releasePollerLease(
  db: Kysely<Tables>,
  input: ReleasePollerLeaseInput,
): Promise<PollerLeaseReleaseResult> {
  const now = input.now ?? new Date();
  const expiredAt = new Date(now.getTime() - 1_000);

  const released = await db
    .updateTable("scope_poller_leases")
    .set({
      holder_host_key: null,
      lease_until: expiredAt,
      updated_at: now,
    })
    .where("scope_id", "=", input.scopeId)
    .where("poller_key", "=", input.pollerKey)
    .where("holder_host_key", "=", input.hostKey)
    .where("fencing_epoch", "=", String(input.fencingEpoch))
    .returning(["fencing_epoch"])
    .executeTakeFirst();

  if (released) {
    return { released: true, fencingEpoch: Number(released.fencing_epoch) };
  }

  const current = await db
    .selectFrom("scope_poller_leases")
    .select(["fencing_epoch"])
    .where("scope_id", "=", input.scopeId)
    .where("poller_key", "=", input.pollerKey)
    .executeTakeFirst();

  return current
    ? { released: false, fencingEpoch: Number(current.fencing_epoch) }
    : { released: false };
}

/**
 * Authenticated host routes for cloud-backed single-poller leases (`/v1/triggers/leases/*`).
 */
export function pollerLeaseRoutes({
  db,
  verifier,
  limiter,
}: {
  db: Kysely<Tables>;
  verifier: Services["verifier"];
  limiter: Services["limiter"];
}) {
  const hostOnly = requireIdentity(verifier, db, { accept: ["host"] });
  const app = new Hono<AuthEnv>();

  app.use(hostOnly, perUser(limiter, "trigger-leases", 600));

  app.post("/acquire", async (c) => {
    const identity = c.get("identity");
    const hostKey = identity.deviceKey;
    if (!hostKey) {
      throw new ApiFailure(403, "forbidden", "Host identity is required.");
    }
    const input = await readBody(c, "PollerLeaseAcquire");
    if (!(await isAuthorizedScope(db, input.scopeId, identity.userId))) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }
    const result = await acquirePollerLease(db, {
      scopeId: input.scopeId,
      pollerKey: input.pollerKey,
      hostKey,
      ttlMs: input.ttlMs,
      requiredCapabilities: input.requiredCapabilities,
      hostCapabilities: input.hostCapabilities,
    });
    return c.json(result, 200);
  });

  app.post("/renew", async (c) => {
    const identity = c.get("identity");
    const hostKey = identity.deviceKey;
    if (!hostKey) {
      throw new ApiFailure(403, "forbidden", "Host identity is required.");
    }
    const input = await readBody(c, "PollerLeaseRenew");
    if (!(await isAuthorizedScope(db, input.scopeId, identity.userId))) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }
    const result = await renewPollerLease(db, {
      scopeId: input.scopeId,
      pollerKey: input.pollerKey,
      hostKey,
      fencingEpoch: input.fencingEpoch,
      ttlMs: input.ttlMs,
    });
    return c.json(result, 200);
  });

  app.post("/release", async (c) => {
    const identity = c.get("identity");
    const hostKey = identity.deviceKey;
    if (!hostKey) {
      throw new ApiFailure(403, "forbidden", "Host identity is required.");
    }
    const input = await readBody(c, "PollerLeaseRelease");
    if (!(await isAuthorizedScope(db, input.scopeId, identity.userId))) {
      throw new ApiFailure(
        403,
        "forbidden",
        "You are not an active member of this trigger scope.",
      );
    }
    const result = await releasePollerLease(db, {
      scopeId: input.scopeId,
      pollerKey: input.pollerKey,
      hostKey,
      fencingEpoch: input.fencingEpoch,
    });
    return c.json(result, 200);
  });

  return app;
}
