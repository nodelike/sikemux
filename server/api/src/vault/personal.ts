import { randomBytes } from "node:crypto";
import type {
  VaultHostModePut,
  VaultPersonal,
  VaultPersonalDoc,
  VaultPersonalEntry,
  VaultPersonalEntryPut,
} from "@sikemux/protocol";
import { sql, type Kysely, type Transaction } from "kysely";

import { audit } from "../audit.ts";
import type { Tables } from "../db.ts";
import { appendEvent } from "../events/log.ts";
import type { ServerExtension } from "../extension.ts";
import { ApiFailure, badRequest, notFound } from "../http.ts";
import type { Logger } from "../log.ts";
import { removeStashFiles, type StashFiles } from "../stash/files.ts";
import {
  atCurrent,
  conflict,
  lockedVault,
  requireHolder,
  type Asker,
} from "./change.ts";

export const MAX_PERSONAL_DOC_BYTES = 32 * 1024 * 1024;
const MAX_PERSONAL_ITEMS = 5000;
/** Items are small and documents carry the bulk; this keeps a rotation's body, which reseals every item, bounded. */
export const MAX_PERSONAL_ENTRY_BYTES = 32 * 1024 * 1024;
const PRO_QUOTA = 1024 * 1024 * 1024;
const FREE_QUOTA = 100 * 1024 * 1024;

const ENTRY_COLUMNS = [
  "id",
  "generation",
  "sealed",
  "revision",
  "updated_by",
  "updated_at",
] as const;
const DOC_COLUMNS = [
  "id",
  "size",
  "revision",
  "updated_by",
  "updated_at",
] as const;

function full(message: string): ApiFailure {
  return new ApiFailure(413, "payload_too_large", message);
}

function toEntry(
  row: Pick<
    Tables["vault_personal_entries"],
    "id" | "generation" | "sealed" | "revision" | "updated_by"
  > & { updated_at: Date },
): VaultPersonalEntry {
  return {
    id: row.id,
    generation: row.generation,
    sealed: row.sealed,
    revision: row.revision,
    updatedBy: row.updated_by,
    updatedAt: row.updated_at.toISOString(),
  };
}

function toDoc(row: {
  id: string;
  size: string;
  revision: number;
  updated_by: string;
  updated_at: Date;
}): VaultPersonalDoc {
  return {
    id: row.id,
    size: Number(row.size),
    revision: row.revision,
    updatedBy: row.updated_by,
    updatedAt: row.updated_at.toISOString(),
  };
}

async function quotaOf(
  db: Kysely<Tables>,
  userId: string,
  extension?: ServerExtension,
): Promise<number> {
  const plan = extension?.accountPlan
    ? await extension.accountPlan(db, userId)
    : "free";
  return plan === "free" ? FREE_QUOTA : PRO_QUOTA;
}

/** Bytes the account's items and documents take, leaving out the item or document being replaced. */
async function usage(
  db: Kysely<Tables>,
  userId: string,
  except: { entry?: string; doc?: string } = {},
) {
  const { rows } = await sql<{ entries: string; docs: string }>`
    select
      (select coalesce(sum(length(sealed)), 0) from vault_personal_entries
        where user_id = ${userId} and id is distinct from ${except.entry ?? null}) as entries,
      (select coalesce(sum(size), 0) from vault_personal_docs
        where user_id = ${userId} and id is distinct from ${except.doc ?? null}) as docs`.execute(
    db,
  );
  const [row] = rows;
  return { entries: Number(row?.entries ?? 0), docs: Number(row?.docs ?? 0) };
}

/** The vault's current generation, once the asking host is known to hold its key. */
async function heldGeneration(
  db: Kysely<Tables>,
  asker: Asker,
): Promise<number> {
  const vault = await db
    .selectFrom("vaults")
    .select("generation")
    .where("user_id", "=", asker.userId)
    .executeTakeFirst();
  if (!vault) throw notFound("The account has no vault.");
  await requireHolder(db, asker, vault.generation);
  return vault.generation;
}

async function lockedHeld(trx: Transaction<Tables>, asker: Asker) {
  const { generation } = await lockedVault(trx, asker.userId);
  await requireHolder(trx, asker, generation);
  return generation;
}

async function countOf(
  trx: Transaction<Tables>,
  table: "vault_personal_entries" | "vault_personal_docs",
  userId: string,
): Promise<number> {
  const { count } = await trx
    .selectFrom(table)
    .select((eb) => eb.fn.countAll<string>().as("count"))
    .where("user_id", "=", userId)
    .executeTakeFirstOrThrow();
  return Number(count);
}

async function changed(
  trx: Transaction<Tables>,
  { userId, hostKey }: Asker,
  action:
    | "vault.personal_put"
    | "vault.personal_removed"
    | "vault.personal_doc_put"
    | "vault.personal_doc_removed",
  id: string,
  detail: Record<string, number>,
) {
  await appendEvent(trx, { userId, type: "vault.changed" });
  await audit(trx, {
    userId,
    actor: `device:${hostKey}`,
    action,
    subject: id,
    detail,
  });
}

async function removeBlob(store: StashFiles | null, name: string, log: Logger) {
  if (!store) return;
  try {
    await removeStashFiles(store, [name]);
  } catch (error) {
    log.warn({ err: error }, "a personal vault document was left in storage");
  }
}

export async function personalState(
  db: Kysely<Tables>,
  asker: Asker,
  extension?: ServerExtension,
): Promise<VaultPersonal> {
  await heldGeneration(db, asker);
  const { userId } = asker;
  const [entries, docs, modes, used, quota] = await Promise.all([
    db
      .selectFrom("vault_personal_entries")
      .select(ENTRY_COLUMNS)
      .where("user_id", "=", userId)
      .orderBy("id")
      .execute(),
    db
      .selectFrom("vault_personal_docs")
      .select(DOC_COLUMNS)
      .where("user_id", "=", userId)
      .orderBy("id")
      .execute(),
    db
      .selectFrom("vault_host_modes")
      .select(["host_key", "mode"])
      .where("user_id", "=", userId)
      .orderBy("host_key")
      .execute(),
    usage(db, userId),
    quotaOf(db, userId, extension),
  ]);
  return {
    entries: entries.map(toEntry),
    docs: docs.map(toDoc),
    used: used.entries + used.docs,
    quota,
    modes: modes.map((row) => ({ hostKey: row.host_key, mode: row.mode })),
  };
}

export async function putPersonalEntry(
  db: Kysely<Tables>,
  asker: Asker,
  id: string,
  { generation, sealed, revision }: VaultPersonalEntryPut,
  extension?: ServerExtension,
): Promise<VaultPersonalEntry> {
  const { userId, hostKey } = asker;
  return db.transaction().execute(async (trx) => {
    atCurrent(await lockedHeld(trx, asker), generation);
    const existing = await trx
      .selectFrom("vault_personal_entries")
      .select("revision")
      .where("user_id", "=", userId)
      .where("id", "=", id)
      .executeTakeFirst();
    if ((existing?.revision ?? 0) !== revision)
      throw conflict(
        existing
          ? `The item is at revision ${existing.revision}, not ${revision}.`
          : "The vault has no such item; add it at revision 0.",
      );
    if (
      !existing &&
      (await countOf(trx, "vault_personal_entries", userId)) >=
        MAX_PERSONAL_ITEMS
    )
      throw full(`A vault holds at most ${MAX_PERSONAL_ITEMS} items.`);
    const used = await usage(trx, userId, { entry: id });
    if (used.entries + sealed.length > MAX_PERSONAL_ENTRY_BYTES)
      throw full(
        `A vault's items take at most ${MAX_PERSONAL_ENTRY_BYTES} bytes; keep large values in documents.`,
      );
    if (
      used.entries + used.docs + sealed.length >
      (await quotaOf(trx, userId, extension))
    )
      throw full("The account's vault is full.");
    const row = await trx
      .insertInto("vault_personal_entries")
      .values({
        user_id: userId,
        id,
        generation,
        sealed,
        revision: 1,
        updated_by: hostKey,
      })
      .onConflict((oc) =>
        oc.columns(["user_id", "id"]).doUpdateSet({
          generation,
          sealed,
          revision: revision + 1,
          updated_by: hostKey,
          updated_at: sql<Date>`now()`,
        }),
      )
      .returning(ENTRY_COLUMNS)
      .executeTakeFirstOrThrow();
    await changed(trx, asker, "vault.personal_put", id, {
      generation,
      revision: row.revision,
    });
    return toEntry(row);
  });
}

/** Removes an item and its document, if it has one. */
export async function removePersonalEntry(
  db: Kysely<Tables>,
  store: StashFiles | null,
  asker: Asker,
  id: string,
  revision: number,
  log: Logger,
): Promise<void> {
  const { userId } = asker;
  const blob = await db.transaction().execute(async (trx) => {
    await lockedHeld(trx, asker);
    const removed = await trx
      .deleteFrom("vault_personal_entries")
      .where("user_id", "=", userId)
      .where("id", "=", id)
      .where("revision", "=", revision)
      .returning("id")
      .executeTakeFirst();
    if (!removed) {
      const existing = await trx
        .selectFrom("vault_personal_entries")
        .select("revision")
        .where("user_id", "=", userId)
        .where("id", "=", id)
        .executeTakeFirst();
      if (!existing) throw notFound("No item with that id is in the vault.");
      throw conflict(
        `The item is at revision ${existing.revision}, not ${revision}.`,
      );
    }
    const doc = await trx
      .deleteFrom("vault_personal_docs")
      .where("user_id", "=", userId)
      .where("id", "=", id)
      .returning("stored_as")
      .executeTakeFirst();
    await changed(trx, asker, "vault.personal_removed", id, { revision });
    return doc?.stored_as;
  });
  if (blob) await removeBlob(store, blob, log);
}

/**
 * Keeps a sealed document in the stash's encrypted file store under a fresh name, so a
 * replacement is whole before it counts and the one it replaces goes after.
 */
export async function putPersonalDoc(
  db: Kysely<Tables>,
  store: StashFiles,
  asker: Asker,
  id: string,
  revision: number,
  upload: {
    declared: number;
    body: AsyncIterable<Uint8Array>;
    checkBody: (sha256: string) => void;
    log: Logger;
  },
  extension?: ServerExtension,
): Promise<VaultPersonalDoc> {
  const { userId, hostKey } = asker;
  const tooLarge = `A document is at most ${MAX_PERSONAL_DOC_BYTES} bytes.`;
  if (upload.declared > MAX_PERSONAL_DOC_BYTES) throw badRequest(tooLarge);
  await heldGeneration(db, asker);
  const name = randomBytes(16).toString("base64url");
  const written = await store
    .write(name, upload.body, MAX_PERSONAL_DOC_BYTES)
    .catch((error: unknown) => {
      if (error instanceof ApiFailure && error.status === 413)
        throw badRequest(tooLarge);
      throw error;
    });
  try {
    if (written.size === 0) throw badRequest("A document is not empty.");
    upload.checkBody(written.sha256);
    const { doc, replaced } = await db.transaction().execute(async (trx) => {
      await lockedHeld(trx, asker);
      const existing = await trx
        .selectFrom("vault_personal_docs")
        .select(["revision", "stored_as"])
        .where("user_id", "=", userId)
        .where("id", "=", id)
        .executeTakeFirst();
      if ((existing?.revision ?? 0) !== revision)
        throw conflict(
          existing
            ? `The document is at revision ${existing.revision}, not ${revision}.`
            : "The vault has no such document; add it at revision 0.",
        );
      if (
        !existing &&
        (await countOf(trx, "vault_personal_docs", userId)) >=
          MAX_PERSONAL_ITEMS
      )
        throw full(`A vault holds at most ${MAX_PERSONAL_ITEMS} documents.`);
      const used = await usage(trx, userId, { doc: id });
      if (
        used.entries + used.docs + written.size >
        (await quotaOf(trx, userId, extension))
      )
        throw full("The account's vault is full.");
      const row = await trx
        .insertInto("vault_personal_docs")
        .values({
          user_id: userId,
          id,
          stored_as: name,
          size: written.size,
          revision: 1,
          updated_by: hostKey,
        })
        .onConflict((oc) =>
          oc.columns(["user_id", "id"]).doUpdateSet({
            stored_as: name,
            size: written.size,
            revision: revision + 1,
            updated_by: hostKey,
            updated_at: sql<Date>`now()`,
          }),
        )
        .returning(DOC_COLUMNS)
        .executeTakeFirstOrThrow();
      await changed(trx, asker, "vault.personal_doc_put", id, {
        size: written.size,
        revision: row.revision,
      });
      await store.commit(name);
      return { doc: toDoc(row), replaced: existing?.stored_as };
    });
    if (replaced) await removeBlob(store, replaced, upload.log);
    return doc;
  } catch (error) {
    await store.discard(name);
    throw error;
  }
}

export async function readPersonalDoc(
  db: Kysely<Tables>,
  store: StashFiles,
  asker: Asker,
  id: string,
  log: Logger,
  signal?: AbortSignal,
): Promise<ReadableStream | null> {
  await heldGeneration(db, asker);
  const row = await db
    .selectFrom("vault_personal_docs")
    .select("stored_as")
    .where("user_id", "=", asker.userId)
    .where("id", "=", id)
    .executeTakeFirst();
  if (!row) throw notFound("No document with that id is in the vault.");
  const stream = await store.read(row.stored_as, log, signal);
  if (signal?.aborted) {
    await stream?.cancel().catch(() => {});
    return null;
  }
  if (!stream) throw notFound("No document with that id is in the vault.");
  return stream;
}

export async function removePersonalDoc(
  db: Kysely<Tables>,
  store: StashFiles | null,
  asker: Asker,
  id: string,
  revision: number,
  log: Logger,
): Promise<void> {
  const { userId } = asker;
  const blob = await db.transaction().execute(async (trx) => {
    await lockedHeld(trx, asker);
    const removed = await trx
      .deleteFrom("vault_personal_docs")
      .where("user_id", "=", userId)
      .where("id", "=", id)
      .where("revision", "=", revision)
      .returning("stored_as")
      .executeTakeFirst();
    if (!removed) {
      const existing = await trx
        .selectFrom("vault_personal_docs")
        .select("revision")
        .where("user_id", "=", userId)
        .where("id", "=", id)
        .executeTakeFirst();
      if (!existing)
        throw notFound("No document with that id is in the vault.");
      throw conflict(
        `The document is at revision ${existing.revision}, not ${revision}.`,
      );
    }
    await changed(trx, asker, "vault.personal_doc_removed", id, { revision });
    return removed.stored_as;
  });
  await removeBlob(store, blob, log);
}

/** Sets how one of the account's hosts keeps the person's own vault. */
export async function setHostMode(
  db: Kysely<Tables>,
  asker: Asker,
  target: string,
  { mode }: VaultHostModePut,
): Promise<void> {
  const { userId, hostKey } = asker;
  await db.transaction().execute(async (trx) => {
    await lockedHeld(trx, asker);
    const host = await trx
      .selectFrom("devices")
      .select("key")
      .where("user_id", "=", userId)
      .where("key", "=", target)
      .where("role", "=", "host")
      .executeTakeFirst();
    if (!host) throw badRequest("That device is not a host on the account.");
    await trx
      .insertInto("vault_host_modes")
      .values({ user_id: userId, host_key: target, mode, set_by: hostKey })
      .onConflict((oc) =>
        oc.columns(["user_id", "host_key"]).doUpdateSet({
          mode,
          set_by: hostKey,
          set_at: sql<Date>`now()`,
        }),
      )
      .execute();
    await appendEvent(trx, { userId, type: "vault.changed" });
    await audit(trx, {
      userId,
      actor: `device:${hostKey}`,
      action: "vault.host_mode",
      detail: { hostKey: target, mode },
    });
  });
}
