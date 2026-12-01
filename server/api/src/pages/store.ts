import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import type {
  PageShare,
  PageShareState,
  PageUploadSession,
} from "@sikemux/protocol";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding } from "../auth.ts";
import type { Tables } from "../db.ts";
import { signInOf } from "../devices/register.ts";
import { ApiFailure, badRequest, conflict, notFound } from "../http.ts";
import type { Logger } from "../log.ts";
import type { StashFiles, StashTarget } from "../stash/files.ts";
import { PAGE_ASSET_ID, removePageFiles } from "../stash/files.ts";

/** A sealed page as the host sends it: 25 MiB of base64url text. */
export const MAX_PAGE_BYTES = 25 * 1024 * 1024;
export const MAX_PAGE_ASSET_COUNT = 256;
export const MAX_PAGE_ASSET_BYTES = 512 * 1024 * 1024;
export const MAX_TOTAL_PAGE_BYTES = 1024 * 1024 * 1024;
export const UPLOAD_SESSION_SECONDS = 900;
export const ASSET_GET_PRESIGN_SECONDS = 900;
const MAX_PENDING_UPLOADS_PER_USER = 10;
const HEAD_CONCURRENCY = 8;
const MIN_CHUNKED_ASSET_BYTES = 16;
const MANIFEST_CONTENT_TYPE = "text/plain; charset=utf-8";
const ASSET_CONTENT_TYPE = "application/octet-stream";
export const MAX_LIVE_PAGES = 50;
export const MAX_PAGE_DAYS = 30;
/** How long a page's row outlives its link, so its host can still read how it ended. */
const KEPT_AFTER_DAYS = 30;

export interface PageUploadAsset {
  id: string;
  size: number;
}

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

async function runBounded<T>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T) => Promise<void>,
): Promise<void> {
  let cursor = 0;
  const lanes = Array.from(
    { length: Math.min(concurrency, items.length) },
    async () => {
      for (;;) {
        const index = cursor;
        cursor += 1;
        if (index >= items.length) return;
        await worker(items[index] as T);
      }
    },
  );
  await Promise.all(lanes);
}

/**
 * Starts a direct-to-R2 upload session for a shared page and its chunked-AEAD assets.
 */
export async function startPageUpload(
  db: Kysely<Tables>,
  store: StashFiles,
  { userId, hostKey }: { userId: string; hostKey: string },
  id: string,
  settings: PageSettings,
  manifestSize: number,
  assets: readonly PageUploadAsset[],
): Promise<PageUploadSession> {
  if (!store.hasR2)
    throw new ApiFailure(
      503,
      "unavailable",
      "This server does not support direct media uploads.",
    );
  if (!Number.isSafeInteger(manifestSize) || manifestSize <= 0)
    throw badRequest("manifestSize must be a positive integer.");
  if (manifestSize > MAX_PAGE_BYTES)
    throw new ApiFailure(
      413,
      "payload_too_large",
      `A sealed page manifest is limited to ${MAX_PAGE_BYTES} bytes.`,
    );
  if (assets.length > MAX_PAGE_ASSET_COUNT)
    throw new ApiFailure(
      413,
      "payload_too_large",
      `A shared page is limited to ${MAX_PAGE_ASSET_COUNT} assets.`,
    );

  const seen = new Set<string>();
  let totalBytes = manifestSize;
  const normalizedAssets: PageUploadAsset[] = [];
  for (const asset of assets) {
    if (!PAGE_ASSET_ID.test(asset.id))
      throw badRequest("Each asset id must be 1-64 base64url characters.");
    if (seen.has(asset.id)) throw badRequest(`Duplicate asset id ${asset.id}.`);
    seen.add(asset.id);
    if (
      !Number.isSafeInteger(asset.size) ||
      asset.size < MIN_CHUNKED_ASSET_BYTES
    )
      throw badRequest(
        `Asset ${asset.id} size must be at least ${MIN_CHUNKED_ASSET_BYTES} bytes.`,
      );
    if (asset.size > MAX_PAGE_ASSET_BYTES)
      throw new ApiFailure(
        413,
        "payload_too_large",
        `Each shared asset is limited to ${MAX_PAGE_ASSET_BYTES} bytes.`,
      );
    totalBytes += asset.size;
    if (totalBytes > MAX_TOTAL_PAGE_BYTES)
      throw new ApiFailure(
        413,
        "payload_too_large",
        `A shared page is limited to ${MAX_TOTAL_PAGE_BYTES} total bytes.`,
      );
    normalizedAssets.push({ id: asset.id, size: asset.size });
  }

  const revision = randomBytes(16).toString("base64url");
  const sessionExpiresAt = new Date(Date.now() + UPLOAD_SESSION_SECONDS * 1000);

  await db.transaction().execute(async (trx) => {
    await holdStanding(trx, userId, { exclusive: true });
    await signInOf(trx, userId, hostKey);
    const before = await trx
      .selectFrom("pages")
      .select(["user_id", "ended_at", "expires_at"])
      .where("id", "=", id)
      .forUpdate()
      .executeTakeFirst();
    if (before && before.user_id !== userId)
      throw conflict("Another account shares a page under that id.");
    if (before && (before.ended_at !== null || before.expires_at <= new Date()))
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

    await trx
      .deleteFrom("page_uploads")
      .where("user_id", "=", userId)
      .where("expires_at", "<=", new Date())
      .execute();
    const { pending } = await trx
      .selectFrom("page_uploads")
      .select((eb) => eb.fn.countAll<string>().as("pending"))
      .where("user_id", "=", userId)
      .executeTakeFirstOrThrow();
    if (Number(pending) >= MAX_PENDING_UPLOADS_PER_USER)
      throw new ApiFailure(
        429,
        "rate_limited",
        "Too many page uploads are already in flight. Wait for them to finish and try again.",
      );

    await trx
      .insertInto("page_uploads")
      .values({
        stored_as: revision,
        page_id: id,
        user_id: userId,
        stored_by: hostKey,
        viewer_check: settings.viewerCheck,
        anyone: settings.anyone,
        title: settings.title,
        shared_by: settings.sharedBy,
        page_expires_at: settings.expiresAt,
        manifest_size: manifestSize,
        assets: JSON.stringify(normalizedAssets),
        expires_at: sessionExpiresAt,
      })
      .execute();
  });

  const manifestUrl = store.presignPagePut(
    revision,
    manifestSize,
    MANIFEST_CONTENT_TYPE,
    UPLOAD_SESSION_SECONDS,
  );
  if (!manifestUrl)
    throw new ApiFailure(
      503,
      "unavailable",
      "This server does not support direct media uploads.",
    );

  const presignedAssets = normalizedAssets.map((asset) => {
    const url = store.presignPageAssetPut(
      revision,
      asset.id,
      asset.size,
      ASSET_CONTENT_TYPE,
      UPLOAD_SESSION_SECONDS,
    );
    if (!url)
      throw new ApiFailure(
        503,
        "unavailable",
        "This server does not support direct media uploads.",
      );
    return {
      id: asset.id,
      url,
      contentType: ASSET_CONTENT_TYPE,
    };
  });

  return {
    revision,
    expiresAt: sessionExpiresAt.getTime(),
    manifest: {
      url: manifestUrl,
      contentType: MANIFEST_CONTENT_TYPE,
    },
    assets: presignedAssets,
  };
}

/**
 * Verifies every object uploaded for `revision` exists in R2 with its declared size, then swaps the
 * shared page atomically onto that revision and removes the previous revision's R2 objects.
 */
export async function commitPageUpload(
  db: Kysely<Tables>,
  store: StashFiles,
  { userId, hostKey }: { userId: string; hostKey: string },
  id: string,
  revision: string,
  log: Logger,
): Promise<PageShare> {
  if (!store.hasR2)
    throw new ApiFailure(
      503,
      "unavailable",
      "This server does not support direct media uploads.",
    );

  const session = await db
    .selectFrom("page_uploads")
    .selectAll()
    .where("stored_as", "=", revision)
    .where("page_id", "=", id)
    .where("user_id", "=", userId)
    .executeTakeFirst();
  if (!session || session.expires_at <= new Date())
    throw notFound("That upload session is missing or expired.");

  const manifestSize = Number(session.manifest_size);
  const assets = Array.isArray(session.assets) ? session.assets : [];

  const manifestHead = await store.headPageObject(revision);
  if (!manifestHead || manifestHead.size !== manifestSize)
    throw badRequest(
      "The page manifest is missing or does not match its declared size.",
    );

  await runBounded(assets, HEAD_CONCURRENCY, async (asset) => {
    const head = await store.headPageAsset(revision, asset.id);
    if (!head || head.size !== asset.size)
      throw badRequest(
        `Asset ${asset.id} is missing or does not match its declared size.`,
      );
  });

  const totalSize =
    manifestSize + assets.reduce((sum, asset) => sum + asset.size, 0);

  const { row, replaced } = await db.transaction().execute(async (trx) => {
    await holdStanding(trx, userId, { exclusive: true });
    await signInOf(trx, userId, hostKey);
    const claimed = await trx
      .deleteFrom("page_uploads")
      .where("stored_as", "=", revision)
      .where("page_id", "=", id)
      .where("user_id", "=", userId)
      .where("expires_at", ">", new Date())
      .returning("stored_as")
      .executeTakeFirst();
    if (!claimed) throw notFound("That upload session is missing or expired.");

    const before = await trx
      .selectFrom("pages")
      .select(["user_id", "stored_as", "ended_at", "expires_at"])
      .where("id", "=", id)
      .forUpdate()
      .executeTakeFirst();
    if (before && before.user_id !== userId)
      throw conflict("Another account shares a page under that id.");
    if (before && (before.ended_at !== null || before.expires_at <= new Date()))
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
      stored_as: revision,
      size: totalSize,
      viewer_check: session.viewer_check,
      anyone: session.anyone,
      expires_at: session.page_expires_at,
      title: session.title,
      shared_by: session.shared_by,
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

  if (replaced)
    await removePageFiles(store, [replaced]).catch((error: unknown) =>
      log.warn({ err: error, id }, "could not delete a page's old version"),
    );
  return share(row);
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
  await db
    .deleteFrom("page_uploads")
    .where("expires_at", "<=", new Date())
    .execute();
}
