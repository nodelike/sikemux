import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import type { PageShare, PageShareState } from "@sikemux/protocol";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding } from "../auth.ts";
import type { Tables } from "../db.ts";
import { signInOf } from "../devices/register.ts";
import { ApiFailure, conflict, notFound } from "../http.ts";
import type { Logger } from "../log.ts";
import type { StashFiles, StashTarget } from "../stash/files.ts";
import { removePageFiles } from "../stash/files.ts";

/** A sealed page as the host sends it: 25 MiB of base64url text. */
export const MAX_PAGE_BYTES = 25 * 1024 * 1024;
export const MAX_LIVE_PAGES = 50;
export const MAX_PAGE_DAYS = 30;
/** How long a page's row outlives its link, so its host can still read how it ended. */
const KEPT_AFTER_DAYS = 30;

export interface PageSettings {
  viewerCheck: string;
  anyone: boolean;
  expiresAt: Date;
  /** What the link previews as, when the host sent it: these two are all the server can read. */
  title: string | null;
  sharedBy: string | null;
}

interface PageRow {
  id: string;
  views: number;
  ended_at: Date | null;
  expires_at: Date;
}

function share(row: PageRow): PageShare {
  return { id: row.id, expiresAt: row.expires_at.getTime(), views: row.views };
}

function state(row: PageRow): PageShareState {
  return { ...share(row), ended: row.ended_at !== null };
}

/** Fields cleared whenever a page's stored copy is removed (stopped, expired or account deleted). */
function clearedFields() {
  return {
    stored_as: null,
    title: null,
    shared_by: null,
  };
}

function endedFields() {
  return {
    ...clearedFields(),
    ended_at: sql<Date>`coalesce(ended_at, now())`,
    updated_at: new Date(),
  };
}

/**
 * Keeps the sealed page under a new name in the stash's file store, then points the page at it,
 * so a viewer reads the old version or the new one whole. The old version's file goes after.
 */
export async function putPage(
  db: Kysely<Tables>,
  store: StashFiles,
  { userId, hostKey }: { userId: string; hostKey: string },
  id: string,
  settings: PageSettings,
  declared: number,
  body: AsyncIterable<Uint8Array>,
  checkBody: (sha256: string) => void,
  log: Logger,
): Promise<PageShare> {
  if (declared > MAX_PAGE_BYTES)
    throw new ApiFailure(
      413,
      "payload_too_large",
      `A sealed page is limited to ${MAX_PAGE_BYTES} bytes.`,
    );
  const name = randomBytes(16).toString("base64url");
  const written = await store.writeSealedPage(name, body, MAX_PAGE_BYTES);
  let committed = false;
  try {
    checkBody(written.sha256);
    const { row, replaced } = await db.transaction().execute(async (trx) => {
      await holdStanding(trx, userId, { exclusive: true });
      await signInOf(trx, userId, hostKey);
      const before = await trx
        .selectFrom("pages")
        .select(["user_id", "stored_as", "ended_at", "expires_at"])
        .where("id", "=", id)
        .forUpdate()
        .executeTakeFirst();
      if (before && before.user_id !== userId)
        throw conflict("Another account shares a page under that id.");
      if (
        before &&
        (before.ended_at !== null || before.expires_at <= new Date())
      )
        throw notFound("That share has ended.");
      const { live } = await trx
        .selectFrom("pages")
        .select((eb) => eb.fn.countAll<string>().as("live"))
        .where("user_id", "=", userId)
        .where("id", "!=", id)
        .where("ended_at", "is", null)
        .where("expires_at", ">", new Date())
        .executeTakeFirstOrThrow();
      if (Number(live) >= MAX_LIVE_PAGES)
        throw conflict(
          `An account shares at most ${MAX_LIVE_PAGES} pages at once. Stop one to share another.`,
        );
      const values = {
        stored_as: name,
        size: written.size,
        viewer_check: settings.viewerCheck,
        anyone: settings.anyone,
        expires_at: settings.expiresAt,
        title: settings.title,
        shared_by: settings.sharedBy,
        stored_by: hostKey,
      };
      const row = before
        ? await trx
            .updateTable("pages")
            .set({ ...values, updated_at: new Date() })
            .where("id", "=", id)
            .returning(["id", "views", "ended_at", "expires_at"])
            .executeTakeFirstOrThrow()
        : await trx
            .insertInto("pages")
            .values({ id, user_id: userId, ...values })
            .returning(["id", "views", "ended_at", "expires_at"])
            .executeTakeFirstOrThrow();
      return { row, replaced: before?.stored_as ?? null };
    });
    await store.commitSealedPage(name);
    committed = true;
    if (replaced)
      await removePageFiles(store, [replaced]).catch((error: unknown) =>
        log.warn({ err: error, id }, "could not delete a page's old version"),
      );
    return share(row);
  } catch (error) {
    if (!committed) await store.discardSealedPage(name);
    throw error;
  }
}

export async function stopPage(
  db: Kysely<Tables>,
  store: StashFiles | null,
  userId: string,
  id: string,
): Promise<PageShareState> {
  const { row, stored } = await db.transaction().execute(async (trx) => {
    const before = await trx
      .selectFrom("pages")
      .select("stored_as")
      .where("id", "=", id)
      .where("user_id", "=", userId)
      .forUpdate()
      .executeTakeFirst();
    if (!before) throw notFound("The account shares no page with that id.");
    const row = await trx
      .updateTable("pages")
      .set(endedFields())
      .where("id", "=", id)
      .returning(["id", "views", "ended_at", "expires_at"])
      .executeTakeFirstOrThrow();
    return { row, stored: before.stored_as };
  });
  if (stored && store) await removePageFiles(store, [stored]);
  return state(row);
}

/**
 * Ends every shared page of `userId` inside the caller's transaction and returns the stored file
 * names to remove from disk once the transaction commits.
 */
export async function endAccountPages(
  trx: Transaction<Tables>,
  userId: string,
): Promise<string[]> {
  const stopped = await trx
    .with("live", (qb) =>
      qb
        .selectFrom("pages")
        .select(["id", "stored_as"])
        .where("user_id", "=", userId)
        .where((eb) =>
          eb.or([eb("ended_at", "is", null), eb("stored_as", "is not", null)]),
        )
        .forUpdate(),
    )
    .updateTable("pages")
    .set(endedFields())
    .from("live")
    .whereRef("pages.id", "=", "live.id")
    .returning("live.stored_as as stored")
    .execute();
  return stopped.flatMap((row) => (row.stored ? [row.stored] : []));
}

export async function pageState(
  db: Kysely<Tables>,
  userId: string,
  id: string,
): Promise<PageShareState> {
  const row = await db
    .selectFrom("pages")
    .select(["id", "views", "ended_at", "expires_at"])
    .where("id", "=", id)
    .where("user_id", "=", userId)
    .executeTakeFirst();
  if (!row) throw notFound("The account shares no page with that id.");
  return state(row);
}

/** Whether `proof`, the link's HMAC in hex, is the one the host's check was taken of. */
function proves(proof: string, viewerCheck: string): boolean {
  const hashed = createHash("sha256")
    .update(Buffer.from(proof, "hex"))
    .digest();
  return timingSafeEqual(hashed, Buffer.from(viewerCheck, "hex"));
}

export interface ShownPage {
  storedAs: string;
  anyone: boolean;
}

/**
 * The live page a proof opens, or a 404 that never says whether the page is missing, the proof
 * wrong, or the share over.
 */
export async function shownPage(
  db: Kysely<Tables>,
  id: string,
  proof: string,
): Promise<ShownPage> {
  const row = await db
    .selectFrom("pages")
    .select(["stored_as", "viewer_check", "anyone"])
    .where("id", "=", id)
    .where("ended_at", "is", null)
    .where("expires_at", ">", new Date())
    .executeTakeFirst();
  if (!row?.stored_as || !proves(proof, row.viewer_check))
    throw notFound("No page is shared under that link.");
  return { storedAs: row.stored_as, anyone: row.anyone };
}

export interface PreviewedPage {
  userId: string;
  title: string;
  sharedBy: string | null;
}

/** What the live share at `id` previews as, or null when it is not live or its host sent no title. */
export async function previewedPage(
  db: Kysely<Tables>,
  id: string,
): Promise<PreviewedPage | null> {
  const row = await db
    .selectFrom("pages")
    .select(["user_id", "title", "shared_by"])
    .where("id", "=", id)
    .where("stored_as", "is not", null)
    .where("ended_at", "is", null)
    .where("expires_at", ">", new Date())
    .executeTakeFirst();
  if (!row?.title) return null;
  return { userId: row.user_id, title: row.title, sharedBy: row.shared_by };
}

const VIEW_FLUSH_MS = 30_000;
const VIEW_PENDING_MAX = 50_000;

export class PageViewBatcher {
  private queued = new Map<string, number>();
  private inFlight = new Map<string, number>();
  private timer: NodeJS.Timeout | undefined;
  private flushing: Promise<void> = Promise.resolve();
  private readonly db: Kysely<Tables>;
  private readonly log: Logger;

  constructor(db: Kysely<Tables>, log: Logger, intervalMs = VIEW_FLUSH_MS) {
    this.db = db;
    this.log = log;
    if (intervalMs > 0) {
      this.timer = setInterval(() => void this.flush(), intervalMs);
      this.timer.unref();
    }
  }

  record(id: string) {
    const current = this.queued.get(id);
    if (current === undefined && this.queued.size >= VIEW_PENDING_MAX) return;
    this.queued.set(id, (current ?? 0) + 1);
  }

  pending(id: string): number {
    return (this.queued.get(id) ?? 0) + (this.inFlight.get(id) ?? 0);
  }

  flush(): Promise<void> {
    this.flushing = this.flushing.then(() => this.write());
    return this.flushing;
  }

  async stop(): Promise<void> {
    clearInterval(this.timer);
    this.timer = undefined;
    await this.flush();
  }

  private async write() {
    if (this.queued.size === 0) return;
    const batch = this.queued;
    this.queued = new Map();
    this.inFlight = batch;
    const ids = [...batch.keys()];
    const deltas = [...batch.values()];
    try {
      await sql`
        update pages
        set views = pages.views + v.delta
        from unnest(${ids}::text[], ${deltas}::int[]) as v(id, delta)
        where pages.id = v.id`.execute(this.db);
    } catch (error) {
      for (const [id, delta] of batch) {
        const existing = this.queued.get(id);
        if (existing !== undefined || this.queued.size < VIEW_PENDING_MAX)
          this.queued.set(id, (existing ?? 0) + delta);
      }
      this.log.warn({ err: error }, "could not flush pages.views");
    } finally {
      this.inFlight = new Map();
    }
  }
}

export async function countView(db: Kysely<Tables>, id: string): Promise<void> {
  await db
    .updateTable("pages")
    .set({ views: sql<number>`views + 1` })
    .where("id", "=", id)
    .execute();
}

/**
 * Deletes the sealed pages, titles and sharers of expired shares, and the rows of shares that ended or expired more
 * than 30 days ago, so the host could read how each ended until then.
 */
export async function purgePages(
  db: Kysely<Tables>,
  target: string | StashTarget | null,
  log: Logger,
): Promise<void> {
  const expired = await db
    .with("old", (qb) =>
      qb
        .selectFrom("pages")
        .select(["id", "stored_as"])
        .where("stored_as", "is not", null)
        .where("expires_at", "<=", new Date())
        .forUpdate(),
    )
    .updateTable("pages")
    .set(clearedFields())
    .from("old")
    .whereRef("pages.id", "=", "old.id")
    .returning("old.stored_as as stored")
    .execute();
  const files = expired.flatMap((row) => (row.stored ? [row.stored] : []));
  if (target) await removePageFiles(target, files);
  if (files.length) log.info({ pages: files.length }, "deleted expired pages");
  const kept = sql<Date>`now() - make_interval(days => ${KEPT_AFTER_DAYS})`;
  const gone = await db
    .deleteFrom("pages")
    .where((eb) =>
      eb.or([eb("expires_at", "<", kept), eb("ended_at", "<", kept)]),
    )
    .executeTakeFirst();
  if (gone.numDeletedRows > 0n)
    log.info({ pages: Number(gone.numDeletedRows) }, "purged old shared pages");
}
