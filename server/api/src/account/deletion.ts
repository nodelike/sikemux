import release from "@sikemux/protocol/release.json" with { type: "json" };
import { sql, type Kysely } from "kysely";

import { audit, type Actor } from "../audit.ts";
import { invalidateStandingCache, type StandingCache } from "../auth.ts";
import type { Tables } from "../db.ts";
import { removeDevice } from "../devices/removal.ts";
import { appendEvent, notifyAccount } from "../events/log.ts";
import type { ServerExtension } from "../extension.ts";
import type { Logger } from "../log.ts";
import { endAccountPages } from "../pages/store.ts";
import { endAccountExternalRequests } from "../requests/store.ts";
import { retryLater } from "../retry.ts";
import {
  removePageFiles,
  removeStashFiles,
  type StashFiles,
} from "../stash/files.ts";
import {
  endAuthSession,
  type IdentityDirectory,
  type SessionRevoker,
} from "../auth-provider.ts";
import type { ClerkBackend } from "./clerk.ts";

/**
 * How long a deleted account can still be restored. Then the sign-in is deleted in Clerk and
 * the account's records erased; until then its tombstones tell offline hosts it is gone.
 */
export const PURGE_AFTER_DAYS = release.account.restorableDays;

interface DeletionRequest {
  userId: string;
  actor: Actor;
  via: string;
  /** Whether the user is already gone from Clerk, as when Clerk's webhook reports it. */
  deletedInClerk: boolean;
}

interface Deletion {
  requestedAt: Date;
  deletesAt: Date;
  deletedInClerk: boolean;
}

/** After a call to Clerk failed: what to record on the row so the sweeper tries again later. */
function clerkFailed(
  log: Logger,
  what: string,
  failure: Record<string, unknown> & { error: unknown; attempts: number },
) {
  return {
    clerk_attempts: failure.attempts,
    clerk_retry_at: retryLater(log, { service: "Clerk", what }, failure),
  };
}

/**
 * Deletes the account here, in one transaction: every device moves to a tombstone, the account
 * hears device.revoked for each and one account.deleted, and its tokens are refused from now on.
 * It leaves its orgs, and what it pays for is left for `endDeletedBilling` to end with the provider.
 * The sign-in stays in Clerk until the account can no longer be restored. A repeat finds the
 * account marked and changes nothing, except recording Clerk's deletion.
 */
export async function markDeleted(
  db: Kysely<Tables>,
  { userId, actor, via, deletedInClerk }: DeletionRequest,
  stash: StashFiles | null = null,
  extension?: ServerExtension,
): Promise<Deletion> {
  const { deletion, storedPages, storedRequestUploads } = await db
    .transaction()
    .execute(async (trx) => {
      await trx
        .insertInto("users")
        .values({ id: userId })
        .onConflict((oc) => oc.column("id").doNothing())
        .execute();
      const user = await trx
        .selectFrom("users")
        .select(["deleted_at", "purge_after", "clerk_deleted_at"])
        .where("id", "=", userId)
        .forNoKeyUpdate()
        .executeTakeFirstOrThrow();

      if (user.deleted_at) {
        if (deletedInClerk && !user.clerk_deleted_at)
          await recordClerkDeletion(trx, userId, actor);
        return {
          deletion: {
            requestedAt: user.deleted_at,
            deletesAt: user.purge_after ?? user.deleted_at,
            deletedInClerk: deletedInClerk || user.clerk_deleted_at !== null,
          },
          storedPages: [] as string[],
          storedRequestUploads: [] as string[],
        };
      }

      const extraDetail = extension?.onBeforeDeleteAccount
        ? await extension.onBeforeDeleteAccount(trx, userId, actor, {
            handOver: deletedInClerk,
          })
        : {};
      const openSubscriptions = extension?.hasOpenSubscriptions
        ? await extension.hasOpenSubscriptions(trx, userId)
        : false;
      const marked = await trx
        .updateTable("users")
        .set({
          billing_attempts: 0,
          billing_retry_at: openSubscriptions ? sql<Date>`now()` : null,
          deleted_at: sql<Date>`now()`,
          purge_after: sql<Date>`now() + make_interval(days => ${PURGE_AFTER_DAYS})`,
          clerk_deleted_at: deletedInClerk ? sql<Date>`now()` : null,
          clerk_attempts: 0,
          clerk_retry_at: deletedInClerk
            ? null
            : sql<Date>`now() + make_interval(days => ${PURGE_AFTER_DAYS})`,
        })
        .where("id", "=", userId)
        .returning(["deleted_at", "purge_after"])
        .executeTakeFirstOrThrow();
      const storedPages = await endAccountPages(trx, userId);
      const storedRequestUploads = await endAccountExternalRequests(
        trx,
        userId,
      );
      const devices = await trx
        .selectFrom("devices")
        .select("key")
        .where("user_id", "=", userId)
        .orderBy("created_at")
        .execute();
      for (const { key } of devices)
        await removeDevice(
          trx,
          {
            userId,
            key,
            reason: "account_deleted",
            actor,
          },
          extension,
        );
      await appendEvent(trx, { userId, type: "account.deleted" });
      await audit(trx, {
        userId,
        actor,
        action: "account.deletion_requested",
        detail: { via, devices: devices.length, ...extraDetail },
      });
      if (deletedInClerk) await auditClerkDeletion(trx, userId, actor);
      return {
        deletion: {
          requestedAt: marked.deleted_at ?? new Date(),
          deletesAt: marked.purge_after ?? new Date(),
          deletedInClerk,
        },
        storedPages,
        storedRequestUploads,
      };
    });
  invalidateStandingCache(db, userId);
  if (storedPages.length && stash) await removePageFiles(stash, storedPages);
  if (storedRequestUploads.length && stash)
    await removeStashFiles(stash, storedRequestUploads);
  return deletion;
}

/**
 * Freezes an account immediately and broadcasts a `notifyAccount` wake so open `/v1/live`
 * connections close and standing caches invalidate without waiting for a sweep.
 */
export async function freezeAccount(
  db: Kysely<Tables>,
  userId: string,
  {
    actor,
    detail,
    standingCache,
  }: {
    actor: Actor;
    detail?: Record<string, unknown>;
    standingCache?: StandingCache | undefined;
  },
): Promise<Date> {
  const frozenAt = await db.transaction().execute(async (trx) => {
    await trx
      .insertInto("users")
      .values({ id: userId })
      .onConflict((oc) => oc.column("id").doNothing())
      .execute();
    const row = await trx
      .updateTable("users")
      .set({ frozen_at: sql<Date>`coalesce(frozen_at, now())` })
      .where("id", "=", userId)
      .returning("frozen_at")
      .executeTakeFirstOrThrow();
    await notifyAccount(trx, userId);
    await audit(trx, {
      userId,
      actor,
      action: "account.frozen",
      ...(detail ? { detail } : {}),
    });
    return row.frozen_at ?? new Date();
  });
  standingCache?.changed(userId);
  invalidateStandingCache(db, userId);
  return frozenAt;
}

/**
 * Takes back a deletion while the sign-in is still in Clerk. Devices removed by the deletion stay
 * removed: each signs in again. Returns false when Clerk has already deleted the sign-in.
 */
export async function restoreAccount(
  db: Kysely<Tables>,
  userId: string,
  extension?: ServerExtension,
): Promise<boolean> {
  return db.transaction().execute(async (trx) => {
    const user = await trx
      .selectFrom("users")
      .select(["deleted_at", "clerk_deleted_at"])
      .where("id", "=", userId)
      .forUpdate()
      .executeTakeFirst();
    if (!user?.deleted_at) return true;
    if (user.clerk_deleted_at) return false;
    if (
      extension?.canRestoreAccount &&
      !(await extension.canRestoreAccount(trx, userId))
    )
      return false;
    await trx
      .updateTable("users")
      .set({
        deleted_at: null,
        purge_after: null,
        clerk_attempts: 0,
        clerk_retry_at: null,
        billing_attempts: 0,
        billing_retry_at: null,
      })
      .where("id", "=", userId)
      .execute();
    await notifyAccount(trx, userId);
    await audit(trx, {
      userId,
      actor: `user:${userId}`,
      action: "account.restored",
    });
    return true;
  });
}

async function auditClerkDeletion(
  trx: Kysely<Tables>,
  userId: string,
  actor: Actor,
) {
  await audit(trx, {
    userId,
    actor,
    action: "account.deleted_in_clerk",
  });
}

async function recordClerkDeletion(
  trx: Kysely<Tables>,
  userId: string,
  actor: Actor,
) {
  await trx
    .updateTable("users")
    .set({ clerk_deleted_at: sql<Date>`now()`, clerk_retry_at: null })
    .where("id", "=", userId)
    .execute();
  await auditClerkDeletion(trx, userId, actor);
}

/**
 * Asks the active identity provider to delete the user, unless another attempt holds the account
 * or it was already deleted. Returns whether the user is gone from the provider. A failure is
 * recorded for the sweeper to retry.
 */
export async function deleteInClerk(
  db: Kysely<Tables>,
  directory: Pick<IdentityDirectory, "deleteUser"> | null,
  log: Logger,
  userId: string,
): Promise<boolean> {
  if (!directory) {
    log.warn(
      { userId },
      "identity directory is not configured, so deleting this user at the provider waits until it is",
    );
    return false;
  }
  return db.transaction().execute(async (trx) => {
    const user = await trx
      .selectFrom("users")
      .select(["clerk_deleted_at", "clerk_attempts"])
      .where("id", "=", userId)
      .where("deleted_at", "is not", null)
      .forUpdate()
      .skipLocked()
      .executeTakeFirst();
    if (!user) return false;
    if (user.clerk_deleted_at) return true;
    try {
      await directory.deleteUser(userId);
    } catch (error) {
      await trx
        .updateTable("users")
        .set(
          clerkFailed(log, "delete a deleted account", {
            error,
            userId,
            attempts: user.clerk_attempts + 1,
          }),
        )
        .where("id", "=", userId)
        .execute();
      return false;
    }
    await recordClerkDeletion(trx, userId, "system");
    log.info({ userId }, "deleted the user at the identity provider");
    return true;
  });
}

/**
 * Revokes the session that registered a phone removed from elsewhere, so the phone cannot
 * sign itself back in. A failure is recorded for the sweeper to retry.
 */
export async function revokeRemovedSession(
  db: Kysely<Tables>,
  sessions: SessionRevoker | ClerkBackend | null,
  log: Logger,
  key: string,
): Promise<void> {
  if (!sessions) {
    log.warn(
      { key: key.slice(0, 8) },
      "session revoker is not configured, so the removed phone's session stays signed in",
    );
    return;
  }
  await db.transaction().execute(async (trx) => {
    const tombstone = await trx
      .selectFrom("removed_devices")
      .select(["clerk_session_id", "clerk_attempts"])
      .where("key", "=", key)
      .where("clerk_revoked_at", "is", null)
      .where("clerk_retry_at", "is not", null)
      .forUpdate()
      .skipLocked()
      .executeTakeFirst();
    if (!tombstone?.clerk_session_id) return;
    try {
      await endAuthSession(sessions, tombstone.clerk_session_id);
    } catch (error) {
      await trx
        .updateTable("removed_devices")
        .set(
          clerkFailed(log, "revoke a removed phone's session", {
            error,
            key: key.slice(0, 8),
            attempts: tombstone.clerk_attempts + 1,
          }),
        )
        .where("key", "=", key)
        .execute();
      return;
    }
    await trx
      .updateTable("removed_devices")
      .set({ clerk_revoked_at: sql<Date>`now()`, clerk_retry_at: null })
      .where("key", "=", key)
      .execute();
    log.info({ key: key.slice(0, 8) }, "revoked a removed phone's session");
  });
}
