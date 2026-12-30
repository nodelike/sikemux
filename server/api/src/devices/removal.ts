import type { DeviceRole, RevokeReason } from "@sikemux/protocol";
import { sql, type Transaction } from "kysely";

import { audit, type Actor } from "../audit.ts";
import {
  expireAsksForRevokedHost,
  removeKeySlotsForRevokedDevice,
} from "../ask-inbox/sweeper.ts";
import type { Tables } from "../db.ts";
import { appendEvent } from "../events/log.ts";
import type { ServerExtension } from "../extension.ts";
import { leaveVault } from "../vault/leave.ts";

interface Removal {
  userId: string;
  key: string;
  reason: RevokeReason;
  actor: Actor;
  detail?: Record<string, unknown>;
  /** Whether Clerk can end the device's session, which then holds new sign-ins until it has. */
  endsSession?: boolean;
}

export interface Removed {
  key: string;
  role: DeviceRole;
  clerkSessionId: string | null;
  releasedHookScopes?: string[];
}

/**
 * Takes a device off its account: the row moves to a tombstone that keeps its cursor, so a
 * device that was offline still learns why it is gone, and the account hears device.revoked.
 * A host's shared chats end with it, and so do the apps it added to the account; its copy of the
 * vault key goes, and the vault is marked for a new key, as is every org vault it held. The
 * projects it shared with orgs stop being shared.
 */
export async function removeDevice(
  trx: Transaction<Tables>,
  { userId, key, reason, actor, detail = {}, endsSession = true }: Removal,
  extension?: ServerExtension,
): Promise<Removed | undefined> {
  const row = await trx
    .deleteFrom("devices")
    .where("key", "=", key)
    .where("user_id", "=", userId)
    .returning(["key", "role", "name", "acked_event_id", "clerk_session_id"])
    .executeTakeFirst();
  if (!row) return undefined;
  await trx
    .insertInto("removed_devices")
    .values({
      key,
      user_id: userId,
      role: row.role,
      reason,
      acked_event_id: row.acked_event_id,
      clerk_session_id: row.clerk_session_id,
      clerk_retry_at:
        endsSession && reason === "removed" && row.clerk_session_id
          ? sql<Date>`now()`
          : null,
    })
    .execute();
  let releasedHookScopes: string[] = [];
  if (row.role === "host") {
    const released = await trx
      .updateTable("hook_deliveries")
      .set({
        status: "queued",
        lease_holder_host_key: null,
        lease_until: null,
      })
      .where("lease_holder_host_key", "=", key)
      .where("status", "=", "leased")
      .returning("scope_id")
      .execute();
    releasedHookScopes = [
      ...new Set(
        released
          .map((item) => item.scope_id)
          .filter((scopeId): scopeId is string => scopeId !== null),
      ),
    ];
    await trx
      .updateTable("shares")
      .set({ ended_at: sql<Date>`now()`, ended_reason: "stopped" })
      .where("host_key", "=", key)
      .where("ended_at", "is", null)
      .execute();
    await leaveVault(trx, userId, key);
    await expireAsksForRevokedHost(trx, userId, key);
    await extension?.onHostRemoved?.(trx, key);
    const added = await trx
      .selectFrom("devices")
      .select("key")
      .where("registered_by", "=", key)
      .where("user_id", "=", userId)
      .execute();
    for (const app of added)
      await removeDevice(
        trx,
        {
          userId,
          key: app.key,
          reason,
          actor,
          detail: { ...detail, with: key },
          endsSession,
        },
        extension,
      );
  }
  await removeKeySlotsForRevokedDevice(trx, userId, key);
  await appendEvent(trx, {
    userId,
    type: "device.revoked",
    subject: key,
    subjectRole: row.role,
    reason,
  });
  await audit(trx, {
    userId,
    actor,
    action: "device.removed",
    subject: key,
    detail: {
      role: row.role,
      name: row.name,
      reason,
      ...detail,
    },
  });
  return {
    key,
    role: row.role,
    clerkSessionId: row.clerk_session_id,
    ...(releasedHookScopes.length > 0 ? { releasedHookScopes } : {}),
  };
}
