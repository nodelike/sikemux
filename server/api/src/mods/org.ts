import { randomBytes } from "node:crypto";
import type {
  ModConflict,
  ModDocumentPut,
  ModFileStored,
  ModFiles,
  ModStored,
  ModsPulled,
  ModsPurged,
  ModsPush,
  ModsPushed,
} from "@sikemux/protocol";
import { Hono, type Context } from "hono";
import { sql, type Kysely, type Selectable, type Transaction } from "kysely";

import type { Services } from "../app.ts";
import { audit } from "../audit.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import type { Tables } from "../db.ts";
import {
  ApiFailure,
  badRequest,
  forbidden,
  limitBody,
  notFound,
  readBody,
} from "../http.ts";
import { limit, perUser } from "../limits.ts";
import type { Logger } from "../log.ts";
import {
  lockedVault,
  requireHolder,
  vaultChanged,
  type Asker as OrgAsker,
} from "../orgvault/change.ts";
import { memberOf, NOT_IN_ORG, type Member } from "../orgvault/state.ts";
import type { StashFiles } from "../stash/files.ts";
import { removeStashFiles } from "../stash/files.ts";
import { DOCUMENT_COLUMNS, toDocument } from "./documents.ts";
import { MAX_MOD_FILE_BYTES, type ModFile } from "./files.ts";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const MOD_ID = /^[a-z0-9][a-z0-9-]{0,63}$/;
const SEQ = /^(0|[1-9][0-9]{0,15})$/;
const GENERATION = /^[1-9][0-9]{0,8}$/;
const FILE_ID = /^[0-9a-f]{64}$/;
const PUSH_BYTES = 4 * 1024 * 1024;
const PAGE_DOCUMENTS = 500;
const PAGE_SEALED_BYTES = 4 * 1024 * 1024;
const MAX_ORG_SEALED_BYTES = 256 * 1024 * 1024;
const MAX_ORG_FILES_BYTES = 1024 * 1024 * 1024;

type OrgDocumentRow = Pick<
  Selectable<Tables["org_mod_documents"]>,
  (typeof DOCUMENT_COLUMNS)[number]
>;

function modId(c: Context<AuthEnv>): string {
  const mod = c.req.param("mod") ?? "";
  if (!MOD_ID.test(mod))
    throw badRequest(
      "A space or mod id is lowercase letters, digits and dashes, not starting with a dash.",
    );
  return mod;
}

function modFile(c: Context<AuthEnv>): ModFile {
  const file = c.req.param("file") ?? "";
  if (!FILE_ID.test(file))
    throw badRequest("A file id is 64 lowercase hex digits.");
  return { mod: modId(c), file };
}

function orgAsker(c: Context<AuthEnv>): OrgAsker {
  const orgId = c.req.param("orgId") ?? "";
  if (!UUID.test(orgId)) throw notFound(NOT_IN_ORG);
  const { userId, deviceKey } = c.get("identity");
  if (!deviceKey)
    throw forbidden("Only a host syncs org space documents and blobs.");
  return { orgId, userId, hostKey: deviceKey };
}

function generationHeader(c: Context<AuthEnv>): number | undefined {
  const raw = c.req.header("x-org-vault-generation")?.trim();
  if (!raw) return undefined;
  if (!GENERATION.test(raw))
    throw badRequest("X-Org-Vault-Generation must be a positive integer.");
  return Number(raw);
}

function requireActiveTeam(member: Member) {
  if (!member.active)
    throw forbidden(
      "The org's Team plan is not active for this account: org space keeps what it holds and takes nothing new.",
    );
}

async function lockedOrgCounter(trx: Transaction<Tables>, orgId: string) {
  const vault = await lockedVault(trx, orgId);
  await trx
    .insertInto("org_mod_counters")
    .values({ org_id: orgId })
    .onConflict((oc) => oc.column("org_id").doNothing())
    .execute();
  const counter = await trx
    .selectFrom("org_mod_counters")
    .select(["seq", "sealed_bytes", "file_bytes"])
    .where("org_id", "=", orgId)
    .forUpdate()
    .executeTakeFirstOrThrow();
  return {
    generation: vault.generation,
    seq: Number(counter.seq),
    sealedBytes: Number(counter.sealed_bytes),
    fileBytes: Number(counter.file_bytes),
  };
}

const keyOf = (document: { mod: string; id: string }) =>
  `${document.mod}/${document.id}`;

async function pushOrgDocuments(
  db: Kysely<Tables>,
  asker: OrgAsker,
  { generation, documents }: ModsPush,
  headerGeneration?: number,
): Promise<ModsPushed> {
  if (headerGeneration !== undefined && headerGeneration !== generation)
    throw badRequest(
      "X-Org-Vault-Generation header must match the body generation.",
    );
  if (new Set(documents.map(keyOf)).size !== documents.length)
    throw badRequest("Each document is pushed once.");
  const { orgId, userId, hostKey } = asker;
  return db.transaction().execute(async (trx) => {
    const member = await memberOf(trx, orgId, userId);
    requireActiveTeam(member);
    const counter = await lockedOrgCounter(trx, orgId);
    if (counter.generation !== generation)
      throw new ApiFailure(
        409,
        "conflict",
        `The org vault key is at generation ${counter.generation}, not ${generation}.`,
      );
    await requireHolder(trx, asker, generation);
    const existing = await trx
      .selectFrom("org_mod_documents")
      .select(DOCUMENT_COLUMNS)
      .where("org_id", "=", orgId)
      .where(({ eb, refTuple, tuple }) =>
        eb(
          refTuple("mod_id", "doc_id"),
          "in",
          documents.map((document) => tuple(document.mod, document.id)),
        ),
      )
      .execute();
    const current = new Map(
      existing.map((row) => [`${row.mod_id}/${row.doc_id}`, row]),
    );

    const conflicts: ModConflict[] = [];
    const accepted: ModDocumentPut[] = [];
    let sealedBytes = counter.sealedBytes;
    for (const document of documents) {
      const row = current.get(keyOf(document));
      if ((row?.revision ?? 0) !== document.revision) {
        conflicts.push({
          mod: document.mod,
          id: document.id,
          current: row ? toDocument(row) : null,
        });
        continue;
      }
      accepted.push(document);
      sealedBytes += document.sealed.length - (row?.sealed.length ?? 0);
    }
    if (sealedBytes > MAX_ORG_SEALED_BYTES && sealedBytes > counter.sealedBytes)
      throw new ApiFailure(
        413,
        "payload_too_large",
        `An org holds at most ${MAX_ORG_SEALED_BYTES} bytes of sealed space documents.`,
      );
    if (accepted.length === 0)
      return { seq: counter.seq, stored: [], conflicts };

    const stored: ModStored[] = accepted.map((document, index) => ({
      mod: document.mod,
      id: document.id,
      revision: document.revision + 1,
      seq: counter.seq + index + 1,
    }));
    const seq = counter.seq + accepted.length;
    await trx
      .insertInto("org_mod_documents")
      .values(
        accepted.map((document, index) => ({
          org_id: orgId,
          mod_id: document.mod,
          doc_id: document.id,
          generation,
          sealed: document.sealed,
          removed: document.removed,
          revision: document.revision + 1,
          seq: counter.seq + index + 1,
          updated_by: hostKey,
        })),
      )
      .onConflict((oc) =>
        oc.columns(["org_id", "mod_id", "doc_id"]).doUpdateSet((eb) => ({
          generation: eb.ref("excluded.generation"),
          sealed: eb.ref("excluded.sealed"),
          removed: eb.ref("excluded.removed"),
          revision: eb.ref("excluded.revision"),
          seq: eb.ref("excluded.seq"),
          updated_by: eb.ref("excluded.updated_by"),
          updated_at: sql<Date>`now()`,
        })),
      )
      .execute();
    await trx
      .updateTable("org_mod_counters")
      .set({ seq, sealed_bytes: sealedBytes })
      .where("org_id", "=", orgId)
      .execute();
    await vaultChanged(trx, orgId);
    return { seq, stored, conflicts };
  });
}

async function pullOrgDocuments(
  db: Kysely<Tables>,
  orgId: string,
  since: number,
): Promise<ModsPulled> {
  const counter = await db
    .selectFrom("org_mod_counters")
    .select(["seq", "cleared_seq"])
    .where("org_id", "=", orgId)
    .executeTakeFirst();
  const latest = Number(counter?.seq ?? 0);
  const reset =
    since > latest || (since > 0 && since < Number(counter?.cleared_seq ?? 0));
  const after = reset ? 0 : since;

  const { rows } = await sql<OrgDocumentRow & { read: string }>`
    select ${sql.join(DOCUMENT_COLUMNS.map((column) => sql.ref(column)))}, read
    from (
      select *,
        sum(length(sealed)) over (order by seq) - length(sealed) as before,
        count(*) over () as read
      from (
        select * from org_mod_documents
        where org_id = ${orgId} and seq > ${after} and seq <= ${latest}
        order by seq
        limit ${PAGE_DOCUMENTS}
      ) as first
    ) as page
    where before < ${PAGE_SEALED_BYTES}
    order by seq`.execute(db);
  const read = Number(rows[0]?.read ?? 0);
  const more = rows.length < read || read === PAGE_DOCUMENTS;
  const last = rows.at(-1);
  const next = more && last ? Number(last.seq) : latest;
  const purges = await db
    .selectFrom("org_mod_purges")
    .select(["mod_id", "seq"])
    .where("org_id", "=", orgId)
    .where("seq", ">", String(after))
    .where("seq", "<=", String(next))
    .orderBy("seq")
    .execute();
  return {
    documents: rows.map(toDocument),
    purges: purges.map((row) => ({ mod: row.mod_id, seq: Number(row.seq) })),
    next,
    more,
    reset,
  };
}

async function purgeOrgMod(
  db: Kysely<Tables>,
  asker: OrgAsker,
  mod: string,
): Promise<ModsPurged & { storedAs: string[] }> {
  const { orgId, userId, hostKey } = asker;
  return db.transaction().execute(async (trx) => {
    const member = await memberOf(trx, orgId, userId);
    requireActiveTeam(member);
    if (member.role === "user")
      throw forbidden("Only an org owner or admin may purge an org space.");
    const counter = await lockedOrgCounter(trx, orgId);
    await requireHolder(trx, asker, counter.generation);
    const removed = await trx
      .deleteFrom("org_mod_documents")
      .where("org_id", "=", orgId)
      .where("mod_id", "=", mod)
      .returning((eb) => eb.fn("length", ["sealed"]).as("length"))
      .execute();
    const freed = removed.reduce((sum, row) => sum + Number(row.length), 0);
    const files = await trx
      .deleteFrom("org_mod_files")
      .where("org_id", "=", orgId)
      .where("mod_id", "=", mod)
      .returning(["stored_as", "size"])
      .execute();
    const filesFreed = files.reduce((sum, row) => sum + Number(row.size), 0);
    const seq = counter.seq + 1;
    await trx
      .insertInto("org_mod_purges")
      .values({ org_id: orgId, seq, mod_id: mod, purged_by: hostKey })
      .execute();
    await trx
      .updateTable("org_mod_counters")
      .set({
        seq,
        sealed_bytes: counter.sealedBytes - freed,
        file_bytes: sql<number>`file_bytes - ${filesFreed}`,
      })
      .where("org_id", "=", orgId)
      .execute();
    await vaultChanged(trx, orgId);
    await audit(trx, {
      userId,
      actor: `device:${hostKey}`,
      action: "org_mods.purged",
      subject: `${orgId}:${mod}`,
      detail: { documents: removed.length, files: files.length, seq },
    });
    return { seq, storedAs: files.map((row) => row.stored_as) };
  });
}

async function orgStoredAs(
  db: Kysely<Tables>,
  orgId: string,
  { mod, file }: ModFile,
): Promise<string | undefined> {
  const row = await db
    .selectFrom("org_mod_files")
    .select("stored_as")
    .where("org_id", "=", orgId)
    .where("mod_id", "=", mod)
    .where("file_id", "=", file)
    .executeTakeFirst();
  return row?.stored_as;
}

async function listOrgFiles(
  db: Kysely<Tables>,
  orgId: string,
  mod: string,
): Promise<ModFiles> {
  const rows = await db
    .selectFrom("org_mod_files")
    .select("file_id")
    .where("org_id", "=", orgId)
    .where("mod_id", "=", mod)
    .execute();
  return { files: rows.map((row) => row.file_id) };
}

async function putOrgFile(
  db: Kysely<Tables>,
  store: StashFiles,
  asker: OrgAsker,
  file: ModFile,
  generation: number,
  declared: number,
  body: AsyncIterable<Uint8Array>,
  checkBody: (sha256: string) => void,
): Promise<ModFileStored> {
  if (declared > MAX_MOD_FILE_BYTES)
    throw new ApiFailure(
      413,
      "payload_too_large",
      `An org space file is limited to ${MAX_MOD_FILE_BYTES} bytes.`,
    );
  const { orgId, userId, hostKey } = asker;
  const member = await memberOf(db, orgId, userId);
  requireActiveTeam(member);
  if (await orgStoredAs(db, orgId, file)) return { stored: false };
  const name = randomBytes(16).toString("base64url");
  const written = await store.write(name, body, MAX_MOD_FILE_BYTES);
  try {
    checkBody(written.sha256);
    const stored = await db.transaction().execute(async (trx) => {
      const freshMember = await memberOf(trx, orgId, userId);
      requireActiveTeam(freshMember);
      const counter = await lockedOrgCounter(trx, orgId);
      if (counter.generation !== generation)
        throw new ApiFailure(
          409,
          "conflict",
          `The org vault key is at generation ${counter.generation}, not ${generation}.`,
        );
      await requireHolder(trx, asker, generation);
      if (counter.fileBytes + written.size > MAX_ORG_FILES_BYTES)
        throw new ApiFailure(
          413,
          "payload_too_large",
          `An org holds at most ${MAX_ORG_FILES_BYTES} bytes of space files.`,
        );
      const inserted = await trx
        .insertInto("org_mod_files")
        .values({
          org_id: orgId,
          mod_id: file.mod,
          file_id: file.file,
          generation,
          stored_as: name,
          size: written.size,
          stored_by: hostKey,
        })
        .onConflict((oc) =>
          oc.columns(["org_id", "mod_id", "file_id"]).doNothing(),
        )
        .returning("file_id")
        .executeTakeFirst();
      if (!inserted) return false;
      await trx
        .updateTable("org_mod_counters")
        .set({ file_bytes: sql<number>`file_bytes + ${written.size}` })
        .where("org_id", "=", orgId)
        .execute();
      await vaultChanged(trx, orgId);
      await store.commit(name);
      return true;
    });
    if (!stored) await store.discard(name);
    return { stored };
  } catch (error) {
    await store.discard(name);
    throw error;
  }
}

async function readOrgFile(
  db: Kysely<Tables>,
  store: StashFiles,
  orgId: string,
  file: ModFile,
  log: Logger,
): Promise<ReadableStream> {
  const name = await orgStoredAs(db, orgId, file);
  const stream = name ? await store.read(name, log) : null;
  if (!stream) throw notFound("The org holds no such file in that space.");
  return stream;
}

async function removeOrgFile(
  db: Kysely<Tables>,
  store: StashFiles | null,
  asker: OrgAsker,
  file: ModFile,
): Promise<void> {
  const { orgId, userId } = asker;
  const removed = await db.transaction().execute(async (trx) => {
    const member = await memberOf(trx, orgId, userId);
    requireActiveTeam(member);
    const counter = await lockedOrgCounter(trx, orgId);
    await requireHolder(trx, asker, counter.generation);
    const row = await trx
      .deleteFrom("org_mod_files")
      .where("org_id", "=", orgId)
      .where("mod_id", "=", file.mod)
      .where("file_id", "=", file.file)
      .returning(["stored_as", "size"])
      .executeTakeFirst();
    if (row)
      await trx
        .updateTable("org_mod_counters")
        .set({ file_bytes: sql<number>`file_bytes - ${Number(row.size)}` })
        .where("org_id", "=", orgId)
        .execute();
    return row?.stored_as;
  });
  if (removed && store) await removeStashFiles(store, [removed]);
}

export function orgModRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
}: Pick<Services, "database" | "verifier" | "limiter" | "stash">) {
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asUploadingHost = requireIdentity(verifier, db, {
    accept: ["host"],
    streamed: () => true,
  });
  const stored = (): StashFiles => {
    if (!stash)
      throw new ApiFailure(
        503,
        "unavailable",
        "This server keeps no files for org spaces.",
      );
    return stash;
  };

  return new Hono<AuthEnv>()
    .post(
      "/documents",
      limitBody<AuthEnv>(PUSH_BYTES),
      asHost,
      limit<AuthEnv>(limiter, "org-mods-push", 30, (c) => orgAsker(c).hostKey),
      async (c) => {
        const body = await readBody(c, "ModsPush");
        return c.json(
          await pushOrgDocuments(db, orgAsker(c), body, generationHeader(c)),
        );
      },
    )
    .get(
      "/documents",
      asHost,
      perUser(limiter, "org-mods-pull", 240),
      async (c) => {
        const who = orgAsker(c);
        await memberOf(db, who.orgId, who.userId);
        const since = c.req.query("since") ?? "";
        if (!SEQ.test(since))
          throw badRequest(
            "Send the last seq this host saw as ?since=<number>.",
          );
        return c.json(await pullOrgDocuments(db, who.orgId, Number(since)));
      },
    )
    .delete(
      "/:mod/documents",
      asHost,
      perUser(limiter, "org-mods-purge", 30),
      async (c) => {
        const { storedAs, ...purged } = await purgeOrgMod(
          db,
          orgAsker(c),
          modId(c),
        );
        if (stash) await removeStashFiles(stash, storedAs);
        return c.json(purged);
      },
    )
    .get(
      "/:mod/files",
      asHost,
      perUser(limiter, "org-mods-files", 240),
      async (c) => {
        const who = orgAsker(c);
        await memberOf(db, who.orgId, who.userId);
        return c.json(await listOrgFiles(db, who.orgId, modId(c)));
      },
    )
    .put(
      "/:mod/files/:file",
      asUploadingHost,
      limit<AuthEnv>(
        limiter,
        "org-mods-file-put",
        120,
        (c) => orgAsker(c).hostKey,
      ),
      async (c) => {
        const gen = generationHeader(c);
        if (gen === undefined)
          throw badRequest(
            "Send X-Org-Vault-Generation header when uploading an org file.",
          );
        return c.json(
          await putOrgFile(
            db,
            stored(),
            orgAsker(c),
            modFile(c),
            gen,
            Number(c.req.header("content-length") ?? 0),
            c.req.raw.body ?? (async function* () {})(),
            c.get("checkBody"),
          ),
        );
      },
    )
    .get(
      "/:mod/files/:file",
      asHost,
      perUser(limiter, "org-mods-file-get", 600),
      async (c) => {
        const who = orgAsker(c);
        await memberOf(db, who.orgId, who.userId);
        const stream = await readOrgFile(
          db,
          stored(),
          who.orgId,
          modFile(c),
          c.get("log"),
        );
        return c.body(stream, 200, {
          "content-type": "application/octet-stream",
          "cache-control": "private, no-store",
        });
      },
    )
    .delete(
      "/:mod/files/:file",
      asHost,
      perUser(limiter, "org-mods-file-remove", 240),
      async (c) => {
        await removeOrgFile(db, stash, orgAsker(c), modFile(c));
        return c.body(null, 204);
      },
    );
}
