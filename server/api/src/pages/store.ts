import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import type {
  PageAccessLevel,
  PageAccessUpdate,
  PageShare,
  PageShareState,
  PageUploadSession,
} from "@sikemux/protocol";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding } from "../auth.ts";
import type { Tables } from "../db.ts";
import { signInOf } from "../devices/register.ts";
import type { PagePublishPhase, ServerExtension } from "../extension.ts";
import {
  ApiFailure,
  badRequest,
  conflict,
  forbidden,
  notFound,
} from "../http.ts";
import type { Logger } from "../log.ts";
import type { StashFiles } from "../stash/files.ts";
import { PAGE_ASSET_ID, removePageFiles } from "../stash/files.ts";

/** A sealed page as the host sends it: 25 MiB of base64url text. */
export const MAX_PAGE_BYTES = 25 * 1024 * 1024;
export const MAX_PAGE_ASSET_COUNT = 256;
export const MAX_PAGE_ASSET_BYTES = 512 * 1024 * 1024;
export const MAX_TOTAL_PAGE_BYTES = 1024 * 1024 * 1024;
export const UPLOAD_SESSION_SECONDS = 900;
export const ASSET_GET_PRESIGN_SECONDS = 900;
/** Short presigned R2 URL TTL for org-only and project-scoped pages/assets. */
export const NON_PUBLIC_PRESIGN_SECONDS = 120;
const MAX_PENDING_UPLOADS_PER_USER = 10;
const HEAD_CONCURRENCY = 8;
const MIN_CHUNKED_ASSET_BYTES = 16;
const MANIFEST_CONTENT_TYPE = "text/plain; charset=utf-8";
const ASSET_CONTENT_TYPE = "application/octet-stream";
export const MAX_LIVE_PAGES = 50;
/** How long a page's row outlives its link, so its host can still read how it ended. */
const KEPT_AFTER_DAYS = 30;
const UUID_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface PageUploadAsset {
  id: string;
  size: number;
}

export interface PageSettings {
  viewerCheck: string;
  /** What the link previews as, when the host sent it: these are all the server can read. */
  title: string | null;
  sharedBy: string | null;
  kind: string | null;
  /** Requested access scope (`public`, `org`, or `project`). */
  accessLevel?: PageAccessLevel;
  /** Explicit access scope sent by the client, or null when omitted. */
  requestedAccessLevel?: PageAccessLevel | null;
  orgId?: string | null;
  projectId?: string | null;
}

interface PageRow {
  id: string;
  views: number;
  ended_at: Date | null;
  expires_at: Date | null;
  access_level: PageAccessLevel;
  org_id: string | null;
  project_id: string | null;
}

function share(row: PageRow): PageShare {
  return {
    id: row.id,
    expiresAt: row.expires_at ? row.expires_at.getTime() : 0,
    views: row.views,
    accessLevel: row.access_level,
    ...(row.org_id ? { orgId: row.org_id } : {}),
    ...(row.project_id ? { projectId: row.project_id } : {}),
  };
}

function state(row: PageRow): PageShareState {
  return { ...share(row), ended: row.ended_at !== null };
}

function normalizeScopeId(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

async function lookupOrgBranding(
  db: Kysely<Tables> | Transaction<Tables>,
  orgId: string | null,
): Promise<{ id: string; name: string } | undefined> {
  if (!orgId || !UUID_RE.test(orgId)) return undefined;
  const row = await db
    .selectFrom("orgs")
    .select(["id", "name"])
    .where("id", "=", orgId)
    .executeTakeFirst();
  return row ? { id: row.id, name: row.name } : undefined;
}

async function liveOrgMemberRole(
  db: Kysely<Tables> | Transaction<Tables>,
  orgId: string,
  userId: string,
) {
  if (!UUID_RE.test(orgId)) return null;
  const row = await db
    .selectFrom("org_users")
    .select("role")
    .where("org_id", "=", orgId)
    .where("user_id", "=", userId)
    .executeTakeFirst();
  return row?.role ?? null;
}

interface ResolvedPageAccess {
  accessLevel: PageAccessLevel;
  orgId: string | null;
  projectId: string | null;
}

function accessLevelStrictness(level: PageAccessLevel): number {
  switch (level) {
    case "public":
      return 0;
    case "org":
      return 1;
    case "project":
      return 2;
  }
}

async function resolvePublishAccess(
  db: Kysely<Tables> | Transaction<Tables>,
  params: {
    pageId: string;
    userId: string;
    accessLevel: PageAccessLevel;
    requestedAccessLevel: PageAccessLevel | null;
    orgId: string | null;
    projectId: string | null;
    isUpdate: boolean;
    currentAccessLevel: PageAccessLevel | null;
    currentOrgId: string | null;
    currentProjectId: string | null;
    phase: PagePublishPhase;
  },
  extension?: ServerExtension,
): Promise<ResolvedPageAccess> {
  const rawOrgId = normalizeScopeId(params.orgId);
  const rawProjectId = normalizeScopeId(params.projectId);
  const currentOrgId = normalizeScopeId(params.currentOrgId);
  if (currentOrgId && rawOrgId !== currentOrgId) {
    throw forbidden(
      "Cannot remove or change the organization of an existing organization page.",
    );
  }

  if (extension?.pageAccess?.authorizePublish) {
    const decision = await extension.pageAccess.authorizePublish(db, {
      pageId: params.pageId,
      userId: params.userId,
      accessLevel: params.accessLevel,
      requestedAccessLevel: params.requestedAccessLevel,
      orgId: rawOrgId,
      projectId: rawProjectId,
      isUpdate: params.isUpdate,
      currentAccessLevel: params.currentAccessLevel,
      currentOrgId,
      currentProjectId: normalizeScopeId(params.currentProjectId),
      phase: params.phase,
    });
    if (!decision.allowed) {
      throw new ApiFailure(
        decision.status ?? 403,
        decision.code ?? "forbidden",
        decision.message ??
          "You are not permitted to share this page with that access level.",
      );
    }
    const accessLevel = decision.accessLevel ?? params.accessLevel;
    const orgId =
      decision.orgId !== undefined
        ? normalizeScopeId(decision.orgId)
        : rawOrgId;
    const projectId =
      decision.projectId !== undefined
        ? normalizeScopeId(decision.projectId)
        : rawProjectId;
    if (currentOrgId && orgId !== currentOrgId) {
      throw forbidden(
        "Cannot remove or change the organization of an existing organization page.",
      );
    }
    if (accessLevel !== "public" && !orgId) {
      throw badRequest(
        "orgId is required when sharing a non-public organization page.",
      );
    }
    return { accessLevel, orgId, projectId };
  }

  if (params.accessLevel === "project") {
    throw forbidden(
      "Project-scoped shared pages are not enabled on this server.",
    );
  }
  if (params.accessLevel === "org") {
    if (!rawOrgId || !UUID_RE.test(rawOrgId)) {
      throw badRequest(
        "orgId must be a valid organization id when accessLevel is 'org'.",
      );
    }
    const role = await liveOrgMemberRole(db, rawOrgId, params.userId);
    if (!role || role === "guest") {
      throw forbidden(
        "You must be an active non-guest member of this organization to share org-only pages.",
      );
    }
    return { accessLevel: "org", orgId: rawOrgId, projectId: rawProjectId };
  }
  if (rawOrgId !== null) {
    if (!UUID_RE.test(rawOrgId)) {
      throw badRequest("orgId must be a valid organization id.");
    }
    const role = await liveOrgMemberRole(db, rawOrgId, params.userId);
    if (!role || role === "guest") {
      throw forbidden(
        "You must be an active non-guest member of this organization to share pages under it.",
      );
    }
  }
  return { accessLevel: "public", orgId: rawOrgId, projectId: rawProjectId };
}

/** Fields cleared whenever a page's stored copy is removed (stopped, expired or account deleted). */
function clearedFields() {
  return {
    stored_as: null,
    title: null,
    shared_by: null,
    kind: null,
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
  extension?: ServerExtension,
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
        .select([
          "user_id",
          "stored_as",
          "ended_at",
          "access_level",
          "org_id",
          "project_id",
        ])
        .where("id", "=", id)
        .forUpdate()
        .executeTakeFirst();
      if (before && before.user_id !== userId)
        throw conflict("Another account shares a page under that id.");
      if (before && before.ended_at !== null)
        throw notFound("That share has ended.");
      const { live } = await trx
        .selectFrom("pages")
        .select((eb) => eb.fn.countAll<string>().as("live"))
        .where("user_id", "=", userId)
        .where("id", "!=", id)
        .where("ended_at", "is", null)
        .executeTakeFirstOrThrow();
      if (Number(live) >= MAX_LIVE_PAGES)
        throw conflict(
          `An account shares at most ${MAX_LIVE_PAGES} pages at once. Stop one to share another.`,
        );
      const requestedAccessLevel =
        settings.requestedAccessLevel !== undefined
          ? settings.requestedAccessLevel
          : (settings.accessLevel ?? null);
      const candidateAccessLevel: PageAccessLevel =
        requestedAccessLevel ?? before?.access_level ?? "public";
      const candidateOrgId =
        settings.orgId !== undefined
          ? normalizeScopeId(settings.orgId)
          : (before?.org_id ?? null);
      if (before?.org_id && candidateOrgId !== before.org_id) {
        throw forbidden(
          "Cannot remove or change the organization of an existing organization page.",
        );
      }
      const candidateProjectId =
        settings.projectId !== undefined
          ? normalizeScopeId(settings.projectId)
          : (before?.project_id ?? null);
      const resolved = await resolvePublishAccess(
        trx,
        {
          pageId: id,
          userId,
          accessLevel: candidateAccessLevel,
          requestedAccessLevel,
          orgId: candidateOrgId,
          projectId: candidateProjectId,
          isUpdate: Boolean(before),
          currentAccessLevel: before?.access_level ?? null,
          currentOrgId: before?.org_id ?? null,
          currentProjectId: before?.project_id ?? null,
          phase: "put",
        },
        extension,
      );
      const allowPreview = resolved.accessLevel === "public";
      const values = {
        stored_as: name,
        size: written.size,
        viewer_check: settings.viewerCheck,
        anyone: allowPreview,
        access_level: resolved.accessLevel,
        org_id: resolved.orgId,
        project_id: resolved.projectId,
        expires_at: null,
        title: allowPreview ? settings.title : null,
        shared_by: allowPreview ? settings.sharedBy : null,
        kind: allowPreview ? settings.kind : null,
        stored_by: hostKey,
      };
      const row = before
        ? await trx
            .updateTable("pages")
            .set({ ...values, updated_at: new Date() })
            .where("id", "=", id)
            .returning([
              "id",
              "views",
              "ended_at",
              "expires_at",
              "access_level",
              "org_id",
              "project_id",
            ])
            .executeTakeFirstOrThrow()
        : await trx
            .insertInto("pages")
            .values({ id, user_id: userId, ...values })
            .returning([
              "id",
              "views",
              "ended_at",
              "expires_at",
              "access_level",
              "org_id",
              "project_id",
            ])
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
  extension?: ServerExtension,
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
      .select(["user_id", "ended_at", "access_level", "org_id", "project_id"])
      .where("id", "=", id)
      .forUpdate()
      .executeTakeFirst();
    if (before && before.user_id !== userId)
      throw conflict("Another account shares a page under that id.");
    if (before && before.ended_at !== null)
      throw notFound("That share has ended.");
    const { live } = await trx
      .selectFrom("pages")
      .select((eb) => eb.fn.countAll<string>().as("live"))
      .where("user_id", "=", userId)
      .where("id", "!=", id)
      .where("ended_at", "is", null)
      .executeTakeFirstOrThrow();
    if (Number(live) >= MAX_LIVE_PAGES)
      throw conflict(
        `An account shares at most ${MAX_LIVE_PAGES} pages at once. Stop one to share another.`,
      );

    const requestedAccessLevel =
      settings.requestedAccessLevel !== undefined
        ? settings.requestedAccessLevel
        : (settings.accessLevel ?? null);
    const candidateAccessLevel: PageAccessLevel =
      requestedAccessLevel ?? before?.access_level ?? "public";
    const candidateOrgId =
      settings.orgId !== undefined
        ? normalizeScopeId(settings.orgId)
        : (before?.org_id ?? null);
    if (before?.org_id && candidateOrgId !== before.org_id) {
      throw forbidden(
        "Cannot remove or change the organization of an existing organization page.",
      );
    }
    const candidateProjectId =
      settings.projectId !== undefined
        ? normalizeScopeId(settings.projectId)
        : (before?.project_id ?? null);
    const resolved = await resolvePublishAccess(
      trx,
      {
        pageId: id,
        userId,
        accessLevel: candidateAccessLevel,
        requestedAccessLevel,
        orgId: candidateOrgId,
        projectId: candidateProjectId,
        isUpdate: Boolean(before),
        currentAccessLevel: before?.access_level ?? null,
        currentOrgId: before?.org_id ?? null,
        currentProjectId: before?.project_id ?? null,
        phase: "upload_start",
      },
      extension,
    );
    const allowPreview = resolved.accessLevel === "public";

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
        anyone: allowPreview,
        access_level: resolved.accessLevel,
        org_id: resolved.orgId,
        project_id: resolved.projectId,
        title: allowPreview ? settings.title : null,
        shared_by: allowPreview ? settings.sharedBy : null,
        kind: allowPreview ? settings.kind : null,
        page_expires_at: null,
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
  extension?: ServerExtension,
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
      .select([
        "user_id",
        "stored_as",
        "ended_at",
        "access_level",
        "org_id",
        "project_id",
      ])
      .where("id", "=", id)
      .forUpdate()
      .executeTakeFirst();
    if (before && before.user_id !== userId)
      throw conflict("Another account shares a page under that id.");
    if (before && before.ended_at !== null)
      throw notFound("That share has ended.");
    const { live } = await trx
      .selectFrom("pages")
      .select((eb) => eb.fn.countAll<string>().as("live"))
      .where("user_id", "=", userId)
      .where("id", "!=", id)
      .where("ended_at", "is", null)
      .executeTakeFirstOrThrow();
    if (Number(live) >= MAX_LIVE_PAGES)
      throw conflict(
        `An account shares at most ${MAX_LIVE_PAGES} pages at once. Stop one to share another.`,
      );

    if (
      before?.org_id &&
      session.org_id !== null &&
      session.org_id !== before.org_id
    ) {
      throw forbidden(
        "Cannot remove or change the organization of an existing organization page.",
      );
    }
    const lockedStricter =
      before !== undefined &&
      accessLevelStrictness(session.access_level) <
        accessLevelStrictness(before.access_level);
    const effectiveAccessLevel: PageAccessLevel = lockedStricter
      ? before.access_level
      : session.access_level;
    const effectiveRequestedAccessLevel: PageAccessLevel | null = lockedStricter
      ? null
      : session.access_level;
    const effectiveOrgId = before?.org_id ?? session.org_id;
    const effectiveProjectId = before?.project_id ?? session.project_id;

    const resolved = await resolvePublishAccess(
      trx,
      {
        pageId: id,
        userId,
        accessLevel: effectiveAccessLevel,
        requestedAccessLevel: effectiveRequestedAccessLevel,
        orgId: effectiveOrgId,
        projectId: effectiveProjectId,
        isUpdate: Boolean(before),
        currentAccessLevel: before?.access_level ?? null,
        currentOrgId: before?.org_id ?? null,
        currentProjectId: before?.project_id ?? null,
        phase: "upload_commit",
      },
      extension,
    );
    const allowPreview = resolved.accessLevel === "public";

    const values = {
      stored_as: revision,
      size: totalSize,
      viewer_check: session.viewer_check,
      anyone: allowPreview,
      access_level: resolved.accessLevel,
      org_id: resolved.orgId,
      project_id: resolved.projectId,
      expires_at: null,
      title: allowPreview ? session.title : null,
      shared_by: allowPreview ? session.shared_by : null,
      kind: allowPreview ? session.kind : null,
      stored_by: hostKey,
    };
    const row = before
      ? await trx
          .updateTable("pages")
          .set({ ...values, updated_at: new Date() })
          .where("id", "=", id)
          .returning([
            "id",
            "views",
            "ended_at",
            "expires_at",
            "access_level",
            "org_id",
            "project_id",
          ])
          .executeTakeFirstOrThrow()
      : await trx
          .insertInto("pages")
          .values({ id, user_id: userId, ...values })
          .returning([
            "id",
            "views",
            "ended_at",
            "expires_at",
            "access_level",
            "org_id",
            "project_id",
          ])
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
      .returning([
        "id",
        "views",
        "ended_at",
        "expires_at",
        "access_level",
        "org_id",
        "project_id",
      ])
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
    .select([
      "id",
      "views",
      "ended_at",
      "expires_at",
      "access_level",
      "org_id",
      "project_id",
    ])
    .where("id", "=", id)
    .where("user_id", "=", userId)
    .executeTakeFirst();
  if (!row) throw notFound("The account shares no page with that id.");
  return state(row);
}

/**
 * Switches an existing live shared page's access scope in place without changing its URL.
 * Moving to a non-public scope immediately strips stored link-preview metadata.
 */
export async function updatePageAccess(
  db: Kysely<Tables>,
  actorUserId: string,
  id: string,
  update: PageAccessUpdate,
  extension?: ServerExtension,
): Promise<PageShareState> {
  const row = await db.transaction().execute(async (trx) => {
    await holdStanding(trx, actorUserId);
    const before = await trx
      .selectFrom("pages")
      .select([
        "id",
        "user_id",
        "ended_at",
        "access_level",
        "org_id",
        "project_id",
      ])
      .where("id", "=", id)
      .forUpdate()
      .executeTakeFirst();
    if (!before || before.ended_at !== null) {
      throw notFound("The account shares no page with that id.");
    }

    const requestedOrgId =
      update.orgId !== undefined
        ? normalizeScopeId(update.orgId)
        : before.org_id;
    const nextProjectId =
      update.projectId !== undefined
        ? normalizeScopeId(update.projectId)
        : before.project_id;

    let resolved: ResolvedPageAccess;
    if (extension?.pageAccess?.authorizeChangeAccess) {
      const decision = await extension.pageAccess.authorizeChangeAccess(trx, {
        pageId: id,
        actorUserId,
        ownerUserId: before.user_id,
        currentAccessLevel: before.access_level,
        currentOrgId: before.org_id,
        currentProjectId: before.project_id,
        nextAccessLevel: update.accessLevel,
        nextOrgId: requestedOrgId,
        nextProjectId,
      });
      if (!decision.allowed) {
        throw new ApiFailure(
          decision.status ?? 403,
          decision.code ?? "forbidden",
          decision.message ??
            "You are not permitted to change access for this page.",
        );
      }
      // Enforce org immutability after actor authorization so outsiders never see an org oracle.
      if (before.org_id && requestedOrgId !== before.org_id) {
        throw forbidden(
          "Cannot remove or change the organization of an existing organization page.",
        );
      }
      const accessLevel = decision.accessLevel ?? update.accessLevel;
      const orgId =
        decision.orgId !== undefined
          ? normalizeScopeId(decision.orgId)
          : requestedOrgId;
      const projectId =
        decision.projectId !== undefined
          ? normalizeScopeId(decision.projectId)
          : nextProjectId;
      if (before.org_id && orgId !== before.org_id) {
        throw forbidden(
          "Cannot remove or change the organization of an existing organization page.",
        );
      }
      if (accessLevel !== "public" && !orgId) {
        throw badRequest(
          "orgId is required when switching a page to non-public access.",
        );
      }
      resolved = { accessLevel, orgId, projectId };
    } else {
      const isCreator = actorUserId === before.user_id;
      if (before.org_id) {
        const actorOrgRole = await liveOrgMemberRole(
          trx,
          before.org_id,
          actorUserId,
        );
        if (isCreator) {
          if (!actorOrgRole || actorOrgRole === "guest") {
            throw new ApiFailure(
              403,
              "org_access_denied",
              "You must be an active non-guest member of this organization to change access for this page.",
            );
          }
        } else if (actorOrgRole !== "owner" && actorOrgRole !== "admin") {
          throw notFound("The account shares no page with that id.");
        }
      } else if (!isCreator) {
        throw notFound("The account shares no page with that id.");
      }
      if (before.org_id && requestedOrgId !== before.org_id) {
        throw forbidden(
          "Cannot remove or change the organization of an existing organization page.",
        );
      }
      const nextOrgId = before.org_id ?? requestedOrgId;
      resolved = await resolvePublishAccess(
        trx,
        {
          pageId: id,
          userId: actorUserId,
          accessLevel: update.accessLevel,
          requestedAccessLevel: update.accessLevel,
          orgId: nextOrgId,
          projectId: nextProjectId,
          isUpdate: true,
          currentAccessLevel: before.access_level,
          currentOrgId: before.org_id,
          currentProjectId: before.project_id,
          phase: "put",
        },
        extension,
      );
    }

    const stripPreview = resolved.accessLevel !== "public";
    return trx
      .updateTable("pages")
      .set({
        access_level: resolved.accessLevel,
        anyone: resolved.accessLevel === "public",
        org_id: resolved.orgId,
        project_id: resolved.projectId,
        ...(stripPreview ? { title: null, shared_by: null, kind: null } : {}),
        updated_at: new Date(),
      })
      .where("id", "=", id)
      .returning([
        "id",
        "views",
        "ended_at",
        "expires_at",
        "access_level",
        "org_id",
        "project_id",
      ])
      .executeTakeFirstOrThrow();
  });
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
  id: string;
  storedAs: string;
  userId: string;
  accessLevel: PageAccessLevel;
  orgId: string | null;
  projectId: string | null;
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
    .select([
      "stored_as",
      "viewer_check",
      "user_id",
      "access_level",
      "org_id",
      "project_id",
    ])
    .where("id", "=", id)
    .where("ended_at", "is", null)
    .executeTakeFirst();
  if (!row?.stored_as || !proves(proof, row.viewer_check))
    throw notFound("No page is shared under that link.");
  return {
    id,
    storedAs: row.stored_as,
    userId: row.user_id,
    accessLevel: row.access_level,
    orgId: row.org_id,
    projectId: row.project_id,
  };
}

/**
 * Enforces live organization/project access after `shownPage` has already verified `X-Page-Proof`.
 */
export async function authorizePageView(
  db: Kysely<Tables>,
  page: ShownPage,
  viewerUserId: string | null,
  extension?: ServerExtension,
): Promise<void> {
  if (page.accessLevel === "public") return;

  if (extension?.pageAccess?.authorizeView) {
    const decision = await extension.pageAccess.authorizeView(db, {
      pageId: page.id,
      ownerUserId: page.userId,
      accessLevel: page.accessLevel,
      orgId: page.orgId,
      projectId: page.projectId,
      viewerUserId,
    });
    if (!decision.allowed) {
      const status = decision.status ?? (viewerUserId ? 403 : 401);
      const code =
        decision.code ??
        (status === 401 ? "org_sign_in_required" : "org_access_denied");
      const message =
        decision.message ??
        (status === 401
          ? "Sign in to view this organization page."
          : "You do not have access to this organization page.");
      throw new ApiFailure(
        status,
        code,
        message,
        decision.org ? { org: decision.org } : {},
      );
    }
    return;
  }

  const org = await lookupOrgBranding(db, page.orgId);
  if (!org) {
    throw new ApiFailure(
      403,
      "org_access_denied",
      "You do not have access to this organization page.",
    );
  }
  if (!viewerUserId) {
    throw new ApiFailure(
      401,
      "org_sign_in_required",
      "Sign in to view this organization page.",
      { org },
    );
  }
  if (page.accessLevel === "project") {
    throw new ApiFailure(
      403,
      "org_access_denied",
      "You do not have access to this project page.",
      { org },
    );
  }
  const role = await liveOrgMemberRole(db, org.id, viewerUserId);
  if (!role || role === "guest") {
    throw new ApiFailure(
      403,
      "org_access_denied",
      "You are not a member of this organization.",
      { org },
    );
  }
}

export interface PreviewedPage {
  userId: string;
  title: string;
  sharedBy: string | null;
  kind: string | null;
}

/** What the live share at `id` previews as, or null when it is not live, not public, or its host sent no title. */
export async function previewedPage(
  db: Kysely<Tables>,
  id: string,
): Promise<PreviewedPage | null> {
  const row = await db
    .selectFrom("pages")
    .select(["user_id", "title", "shared_by", "kind"])
    .where("id", "=", id)
    .where("access_level", "=", "public")
    .where("stored_as", "is not", null)
    .where("ended_at", "is", null)
    .executeTakeFirst();
  if (!row?.title) return null;
  return {
    userId: row.user_id,
    title: row.title,
    sharedBy: row.shared_by,
    kind: row.kind,
  };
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
 * Deletes the rows of shares that ended more than 30 days ago, so the host could read how each
 * ended until then, plus expired presigned upload sessions.
 */
export async function purgePages(
  db: Kysely<Tables>,
  log: Logger,
): Promise<void> {
  const kept = sql<Date>`now() - make_interval(days => ${KEPT_AFTER_DAYS})`;
  const gone = await db
    .deleteFrom("pages")
    .where("ended_at", "<", kept)
    .executeTakeFirst();
  if (gone.numDeletedRows > 0n)
    log.info({ pages: Number(gone.numDeletedRows) }, "purged old shared pages");
  await db
    .deleteFrom("page_uploads")
    .where("expires_at", "<=", new Date())
    .execute();
}
