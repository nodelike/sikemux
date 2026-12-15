import { sql, type Kysely, type Transaction } from "kysely";

import { audit } from "../audit.ts";
import type { Tables } from "../db.ts";
import { appendEvent, appendEvents, notifyAccount } from "../events/log.ts";
import type { AccountMergeConflict, ServerExtension } from "../extension.ts";
import { PURGE_AFTER_DAYS } from "./deletion.ts";

export type BillingMergeConflict = AccountMergeConflict;

export interface MergeResult {
  alreadyMerged: boolean;
  sourceWasDeleted: boolean;
  devices: number;
  orgs: number;
  pages: number;
  stash: number;
  vaultMoved: boolean;
  vaultConflict: boolean;
  billingConflicts: BillingMergeConflict[];
}

interface MergeRequest {
  sourceUserId: string;
  targetUserId: string;
  messageId: string;
}

export async function mergeAccount(
  db: Kysely<Tables>,
  { sourceUserId, targetUserId, messageId }: MergeRequest,
  extension?: ServerExtension,
): Promise<MergeResult> {
  if (sourceUserId === targetUserId) {
    return {
      alreadyMerged: true,
      sourceWasDeleted: false,
      devices: 0,
      orgs: 0,
      pages: 0,
      stash: 0,
      vaultMoved: false,
      vaultConflict: false,
      billingConflicts: [],
    };
  }

  return db.transaction().execute(async (trx) => {
    for (const id of [sourceUserId, targetUserId].sort()) {
      await trx
        .insertInto("users")
        .values({ id })
        .onConflict((oc) => oc.column("id").doNothing())
        .execute();
    }

    const users = await trx
      .selectFrom("users")
      .selectAll()
      .where("id", "in", [sourceUserId, targetUserId])
      .orderBy("id")
      .forUpdate()
      .execute();

    const source = users.find((u) => u.id === sourceUserId);
    const target = users.find((u) => u.id === targetUserId);
    if (!source || !target)
      throw new Error("Expected both user rows to exist during merge.");

    const already = await trx
      .selectFrom("audit")
      .select("id")
      .where("subject", "=", sourceUserId)
      .where("action", "=", "webhook.user_merged")
      .executeTakeFirst();
    if (already) {
      return {
        alreadyMerged: true,
        sourceWasDeleted: source.deleted_at !== null,
        devices: 0,
        orgs: 0,
        pages: 0,
        stash: 0,
        vaultMoved: false,
        vaultConflict: false,
        billingConflicts: [],
      };
    }

    const sourceWasDeleted = source.deleted_at !== null;

    await mergeUserRow(trx, source, target);

    const movedDevices = await trx
      .updateTable("devices")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .returning(["key", "role"])
      .execute();

    await trx
      .updateTable("removed_devices")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .where("reason", "<>", "account_deleted")
      .execute();

    await trx
      .updateTable("challenges")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    await trx
      .updateTable("host_sign_ins")
      .set({ approved_by: targetUserId })
      .where("approved_by", "=", sourceUserId)
      .execute();

    await trx
      .updateTable("host_removal_sign_outs")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    await trx
      .updateTable("ended_sessions")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    await trx
      .updateTable("shares")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    const movedPages = await trx
      .updateTable("pages")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .returning("id")
      .execute();

    const movedStash = await trx
      .updateTable("stash_items")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .returning("id")
      .execute();

    await trx
      .updateTable("hooks")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    const { vaultMoved, modsMoved, vaultConflict } = await mergeVaultAndMods(
      trx,
      sourceUserId,
      targetUserId,
    );

    const {
      orgs: orgsMoved,
      billingChanged,
      billingConflicts,
    } = extension?.onMergeAccount
      ? await extension.onMergeAccount(trx, sourceUserId, targetUserId)
      : { orgs: 0, billingChanged: false, billingConflicts: [] };

    await trx
      .updateTable("audit")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

    await trx
      .updateTable("audit")
      .set({ actor: `user:${targetUserId}` })
      .where("actor", "=", `user:${sourceUserId}`)
      .execute();

    const targetEvents: Parameters<typeof appendEvents>[1] = [
      ...movedDevices.map((device) => ({
        userId: targetUserId,
        type: "device.added" as const,
        subject: device.key,
        subjectRole: device.role,
      })),
      ...(movedStash[0]
        ? [
            {
              userId: targetUserId,
              type: "stash.added" as const,
              subject: movedStash[0].id,
            },
          ]
        : []),
      ...(vaultMoved
        ? [{ userId: targetUserId, type: "vault.changed" as const }]
        : []),
      ...(modsMoved
        ? [{ userId: targetUserId, type: "mods.changed" as const }]
        : []),
      ...(billingChanged && orgsMoved === 0
        ? [{ userId: targetUserId, type: "plan.changed" as const }]
        : []),
    ];
    if (targetEvents.length) await appendEvents(trx, targetEvents);

    await trx
      .updateTable("users")
      .set({
        deleted_at: sql<Date>`coalesce(deleted_at, now())`,
        clerk_deleted_at: sql<Date>`coalesce(clerk_deleted_at, now())`,
        purge_after: sql<Date>`coalesce(purge_after, now() + make_interval(days => ${PURGE_AFTER_DAYS}))`,
        clerk_attempts: 0,
        clerk_retry_at: null,
        billing_attempts: 0,
        billing_retry_at: billingConflicts.length > 0 ? sql<Date>`now()` : null,
      })
      .where("id", "=", sourceUserId)
      .execute();

    if (!sourceWasDeleted)
      await appendEvent(trx, {
        userId: sourceUserId,
        type: "account.deleted",
      });

    await audit(trx, {
      userId: targetUserId,
      actor: "clerk",
      action: "webhook.user_merged",
      subject: sourceUserId,
      detail: {
        messageId,
        devices: movedDevices.length,
        orgs: orgsMoved,
        pages: movedPages.length,
        stash: movedStash.length,
        vaultMoved,
        vaultConflict,
        billingConflicts: billingConflicts.length,
      },
    });

    return {
      alreadyMerged: false,
      sourceWasDeleted,
      devices: movedDevices.length,
      orgs: orgsMoved,
      pages: movedPages.length,
      stash: movedStash.length,
      vaultMoved,
      vaultConflict,
      billingConflicts,
    };
  });
}

async function mergeUserRow(
  trx: Transaction<Tables>,
  source: {
    staff: boolean;
    admitted_at: Date | null;
    new_kept_at: Date | null;
    stash_seen_at: Date | null;
    frozen_at: Date | null;
  },
  target: {
    id: string;
    staff: boolean;
    admitted_at: Date | null;
    new_kept_at: Date | null;
    stash_seen_at: Date | null;
    frozen_at: Date | null;
  },
) {
  const stashSeenAt =
    target.stash_seen_at && source.stash_seen_at
      ? target.stash_seen_at >= source.stash_seen_at
        ? target.stash_seen_at
        : source.stash_seen_at
      : (target.stash_seen_at ?? source.stash_seen_at);

  const patch: {
    staff?: boolean;
    admitted_at?: Date;
    new_kept_at?: Date;
    stash_seen_at?: Date;
    frozen_at?: Date;
  } = {};

  if (source.staff && !target.staff) patch.staff = true;
  if (!target.admitted_at && source.admitted_at)
    patch.admitted_at = source.admitted_at;
  if (!target.new_kept_at && source.new_kept_at)
    patch.new_kept_at = source.new_kept_at;
  if (stashSeenAt && stashSeenAt.getTime() !== target.stash_seen_at?.getTime())
    patch.stash_seen_at = stashSeenAt;
  if (!target.frozen_at && source.frozen_at) patch.frozen_at = source.frozen_at;

  if (Object.keys(patch).length > 0) {
    await trx
      .updateTable("users")
      .set(patch)
      .where("id", "=", target.id)
      .execute();
    if (patch.frozen_at) await notifyAccount(trx, target.id);
  }
}

async function moveVaultUses(
  trx: Transaction<Tables>,
  sourceUserId: string,
  targetUserId: string,
): Promise<void> {
  await sql`
    insert into vault_uses (user_id, entry_id, plugin, host_key, actor, count, first_at, last_at)
    select ${targetUserId}, entry_id, plugin, host_key, 'host', 1, last_at, last_at
    from vault_uses
    where user_id = ${sourceUserId}
    on conflict (user_id, entry_id, host_key) do update set
      plugin = excluded.plugin,
      actor = 'host',
      count = 1,
      first_at = greatest(vault_uses.last_at, excluded.last_at),
      last_at = greatest(vault_uses.last_at, excluded.last_at)`.execute(trx);
  await trx
    .deleteFrom("vault_uses")
    .where("user_id", "=", sourceUserId)
    .execute();
}

async function mergeVaultAndMods(
  trx: Transaction<Tables>,
  sourceUserId: string,
  targetUserId: string,
): Promise<{
  vaultMoved: boolean;
  modsMoved: boolean;
  vaultConflict: boolean;
}> {
  const [sourceVault, targetVault] = await Promise.all([
    trx
      .selectFrom("vaults")
      .select("user_id")
      .where("user_id", "=", sourceUserId)
      .forUpdate()
      .executeTakeFirst(),
    trx
      .selectFrom("vaults")
      .select("user_id")
      .where("user_id", "=", targetUserId)
      .forUpdate()
      .executeTakeFirst(),
  ]);

  if (!sourceVault) {
    await moveVaultUses(trx, sourceUserId, targetUserId);
    return { vaultMoved: false, modsMoved: false, vaultConflict: false };
  }

  // Personal vaults and mods are end-to-end encrypted under distinct per-account keys.
  if (targetVault) {
    return { vaultMoved: false, modsMoved: false, vaultConflict: true };
  }

  await sql`
    insert into vaults (user_id, generation, recovery_key, recovery_wrap, rotate, created_by, created_at, rotated_at)
    select ${targetUserId}, generation, recovery_key, recovery_wrap, rotate, created_by, created_at, rotated_at
    from vaults
    where user_id = ${sourceUserId}`.execute(trx);

  const sourceModCounter = await trx
    .selectFrom("mod_counters")
    .select("user_id")
    .where("user_id", "=", sourceUserId)
    .forUpdate()
    .executeTakeFirst();

  if (sourceModCounter) {
    await sql`
      insert into mod_counters (user_id, seq, sealed_bytes, cleared_seq, file_bytes)
      select ${targetUserId}, seq, sealed_bytes, cleared_seq, file_bytes
      from mod_counters
      where user_id = ${sourceUserId}`.execute(trx);
  }

  await trx
    .updateTable("vault_keys")
    .set({ user_id: targetUserId })
    .where("user_id", "=", sourceUserId)
    .execute();
  await trx
    .updateTable("vault_entries")
    .set({ user_id: targetUserId })
    .where("user_id", "=", sourceUserId)
    .execute();
  await trx
    .updateTable("vault_ended")
    .set({ user_id: targetUserId })
    .where("user_id", "=", sourceUserId)
    .execute();
  await moveVaultUses(trx, sourceUserId, targetUserId);
  for (const table of [
    "vault_personal_entries",
    "vault_personal_docs",
    "vault_host_modes",
  ] as const)
    await trx
      .updateTable(table)
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();

  if (sourceModCounter) {
    await trx
      .updateTable("mod_documents")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();
    await trx
      .updateTable("mod_purges")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();
    await trx
      .updateTable("mod_files")
      .set({ user_id: targetUserId })
      .where("user_id", "=", sourceUserId)
      .execute();
    await trx
      .deleteFrom("mod_counters")
      .where("user_id", "=", sourceUserId)
      .execute();
  }

  await trx.deleteFrom("vaults").where("user_id", "=", sourceUserId).execute();

  return {
    vaultMoved: true,
    modsMoved: sourceModCounter !== undefined,
    vaultConflict: false,
  };
}
