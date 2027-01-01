import { createHash, createHmac, timingSafeEqual } from "node:crypto";
import { pageAccessLevelValues, type PageAccessLevel } from "@sikemux/protocol";
import type { Context } from "hono";
import { Hono } from "hono";
import type { Kysely } from "kysely";

import type { Services } from "../app.ts";
import {
  optionalIdentity,
  requireIdentity,
  type AuthEnv,
  type Verifier,
} from "../auth.ts";
import type { Tables } from "../db.ts";
import {
  ApiFailure,
  badRequest,
  limitBody,
  notFound,
  oneOf,
  readBody,
  type Env,
} from "../http.ts";
import { clientAddress, limit, perUser } from "../limits.ts";
import { PAGE_ASSET_ID, type StashFiles } from "../stash/files.ts";
import { plainKind, plainName, plainTitle } from "./preview/words.ts";
import {
  ASSET_GET_PRESIGN_SECONDS,
  authorizePageView,
  commitPageUpload,
  NON_PUBLIC_PRESIGN_SECONDS,
  PageViewBatcher,
  pageState,
  putPage,
  shownPage,
  startPageUpload,
  stopPage,
  updatePageAccess,
  type PageSettings,
  type PageUploadAsset,
} from "./store.ts";

export const PAGE_ID = /^[A-Za-z0-9_-]{22}$/;
const HEX_64 = /^[0-9a-f]{64}$/;

export const PAGE_HEADERS = {
  viewerCheck: "x-page-viewer-check",
  title: "x-page-title",
  sharedBy: "x-page-shared-by",
  kind: "x-page-kind",
  proof: "x-page-proof",
  access: "x-page-access",
  orgId: "x-page-org-id",
  projectId: "x-page-project-id",
} as const;

function pageId(c: Context): string {
  const id = c.req.param("id") ?? "";
  if (!PAGE_ID.test(id)) throw notFound("No page is shared under that link.");
  return id;
}

/** A header's text, sent percent-encoded as UTF-8; null when the host did not send it. */
function readText(c: Context, header: string): string | null {
  const sent = c.req.header(header);
  if (sent === undefined) return null;
  try {
    return decodeURIComponent(sent);
  } catch {
    throw badRequest(`${header} is percent-encoded UTF-8.`);
  }
}

function readSettings(c: Context): PageSettings {
  const viewerCheck = c.req.header(PAGE_HEADERS.viewerCheck) ?? "";
  if (!HEX_64.test(viewerCheck))
    throw badRequest(
      "X-Page-Viewer-Check is the viewer proof's SHA-256, in lowercase hex.",
    );
  const title = readText(c, PAGE_HEADERS.title);
  const sharedBy = readText(c, PAGE_HEADERS.sharedBy);
  const kind = readText(c, PAGE_HEADERS.kind);
  const rawAccess = c.req.header(PAGE_HEADERS.access)?.trim();
  const requestedAccessLevel: PageAccessLevel | null =
    rawAccess && rawAccess.length > 0
      ? oneOf("X-Page-Access", rawAccess, pageAccessLevelValues)
      : null;
  const rawOrgId = c.req.header(PAGE_HEADERS.orgId);
  const rawProjectId = c.req.header(PAGE_HEADERS.projectId);
  return {
    viewerCheck,
    title: title && plainTitle(title),
    sharedBy: sharedBy && plainName(sharedBy),
    kind: kind && plainKind(kind),
    accessLevel: requestedAccessLevel ?? "public",
    requestedAccessLevel,
    ...(rawOrgId !== undefined ? { orgId: rawOrgId.trim() || null } : {}),
    ...(rawProjectId !== undefined
      ? { projectId: rawProjectId.trim() || null }
      : {}),
  };
}

function revisionId(c: Context): string {
  const revision = c.req.param("revision") ?? "";
  if (!PAGE_ID.test(revision))
    throw notFound("That upload session is missing or expired.");
  return revision;
}

function assetId(c: Context): string {
  const id = c.req.param("assetId") ?? "";
  if (!PAGE_ASSET_ID.test(id))
    throw notFound("No page asset is shared under that link.");
  return id;
}

interface StartUploadBody {
  settings: PageSettings;
  manifestSize: number;
  assets: PageUploadAsset[];
}

async function readStartUploadBody(c: Context): Promise<StartUploadBody> {
  let raw: unknown;
  try {
    raw = await c.req.json();
  } catch {
    throw badRequest("Request body must be valid JSON.");
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw))
    throw badRequest("Request body must be a JSON object.");
  const body = raw as Record<string, unknown>;
  const viewerCheck =
    typeof body.viewerCheck === "string" ? body.viewerCheck : "";
  if (!HEX_64.test(viewerCheck))
    throw badRequest(
      "viewerCheck is the viewer proof's SHA-256, in lowercase hex.",
    );
  const title =
    body.title === undefined || body.title === null
      ? null
      : typeof body.title === "string"
        ? plainTitle(body.title)
        : (() => {
            throw badRequest("title must be a string.");
          })();
  const sharedBy =
    body.sharedBy === undefined || body.sharedBy === null
      ? null
      : typeof body.sharedBy === "string"
        ? plainName(body.sharedBy)
        : (() => {
            throw badRequest("sharedBy must be a string.");
          })();
  const kind =
    body.kind === undefined || body.kind === null
      ? null
      : typeof body.kind === "string"
        ? plainKind(body.kind)
        : (() => {
            throw badRequest("kind must be a string.");
          })();
  const requestedAccessLevel: PageAccessLevel | null =
    body.accessLevel === undefined || body.accessLevel === null
      ? null
      : typeof body.accessLevel === "string"
        ? oneOf("accessLevel", body.accessLevel, pageAccessLevelValues)
        : (() => {
            throw badRequest("accessLevel must be a string.");
          })();
  const hasOrgId = body.orgId !== undefined;
  const orgId =
    body.orgId === undefined || body.orgId === null
      ? null
      : typeof body.orgId === "string"
        ? body.orgId.trim() || null
        : (() => {
            throw badRequest("orgId must be a string.");
          })();
  const hasProjectId = body.projectId !== undefined;
  const projectId =
    body.projectId === undefined || body.projectId === null
      ? null
      : typeof body.projectId === "string"
        ? body.projectId.trim() || null
        : (() => {
            throw badRequest("projectId must be a string.");
          })();
  const manifestSize =
    typeof body.manifestSize === "number" ? body.manifestSize : NaN;
  const rawAssets = body.assets ?? [];
  if (!Array.isArray(rawAssets)) throw badRequest("assets must be an array.");
  const assets: PageUploadAsset[] = rawAssets.map((item) => {
    if (!item || typeof item !== "object" || Array.isArray(item))
      throw badRequest("Each asset must be an object with id and size.");
    const entry = item as Record<string, unknown>;
    if (typeof entry.id !== "string" || typeof entry.size !== "number")
      throw badRequest("Each asset must have string id and integer size.");
    return { id: entry.id, size: entry.size };
  });
  return {
    settings: {
      viewerCheck,
      title,
      sharedBy,
      kind,
      accessLevel: requestedAccessLevel ?? "public",
      requestedAccessLevel,
      ...(hasOrgId ? { orgId } : {}),
      ...(hasProjectId ? { projectId } : {}),
    },
    manifestSize,
    assets,
  };
}

function applyPrivatePageHeaders(c: Context) {
  c.header("cache-control", "private, no-store");
  c.header("referrer-policy", "no-referrer");
  c.header("x-robots-tag", "noindex, nofollow");
}

async function resolveViewerUserId<E extends Env = Env>(
  c: Context<E>,
  verifier: Verifier,
  db: Kysely<Tables>,
): Promise<string | null> {
  try {
    const identity = await optionalIdentity(c, verifier, db);
    return identity?.userId ?? null;
  } catch (error) {
    // Treat expired/invalid Bearer tokens as signed-out so authorizePageView answers
    // with the structured 401 org_sign_in_required gate (including safe org branding).
    if (error instanceof ApiFailure && error.status === 401) {
      return null;
    }
    throw error;
  }
}

function matchesEtag(header: string | undefined, etag: string): boolean {
  if (!header) return false;
  return header
    .split(",")
    .map((part) => part.trim())
    .some(
      (part) =>
        part === "*" ||
        part === etag ||
        (part.startsWith("W/") && part.slice(2) === etag),
    );
}

function parseByteRange(
  header: string | undefined,
): { start: number; end?: number } | "invalid" | undefined {
  if (!header) return undefined;
  const match = /^bytes=(\d+)-(\d*)$/i.exec(header.trim());
  if (!match) return "invalid";
  const start = Number(match[1]);
  const end = match[2] ? Number(match[2]) : undefined;
  if (!Number.isSafeInteger(start) || start < 0) return "invalid";
  if (end !== undefined && (!Number.isSafeInteger(end) || end < start))
    return "invalid";
  return end !== undefined ? { start, end } : { start };
}

type AssetDownloadScope = "public" | "private";

function signAssetDownloadToken(
  key: Buffer,
  pageId: string,
  storedAs: string,
  assetId: string,
  scope: AssetDownloadScope,
  expiresAt: number,
): string {
  const mac = createHmac("sha256", key)
    .update(`${pageId}.${storedAs}.${assetId}.${scope}.${expiresAt}`)
    .digest("base64url");
  return `${storedAs}.${scope}.${expiresAt}.${mac}`;
}

function verifyAssetDownloadToken(
  key: Buffer,
  token: string,
  pageId: string,
  assetId: string,
): { storedAs: string; scope: AssetDownloadScope } | null {
  const parts = token.split(".");
  if (parts.length !== 4) return null;
  const [storedAs, scope, rawExp, mac] = parts;
  if (!storedAs || !scope || !rawExp || !mac) return null;
  if (scope !== "public" && scope !== "private") return null;
  if (
    !PAGE_ID.test(storedAs) ||
    !/^\d+$/.test(rawExp) ||
    !/^[A-Za-z0-9_-]{43}$/.test(mac)
  )
    return null;
  const expiresAt = Number(rawExp);
  if (!Number.isSafeInteger(expiresAt) || Date.now() >= expiresAt) return null;
  const expected = createHmac("sha256", key)
    .update(`${pageId}.${storedAs}.${assetId}.${scope}.${rawExp}`)
    .digest();
  const provided = Buffer.from(mac, "base64url");
  if (
    provided.length !== expected.length ||
    !timingSafeEqual(provided, expected)
  )
    return null;
  return { storedAs, scope };
}

/**
 * Pages hosts share: each one sealed with the key in its link, kept in object storage or the
 * stash's encrypted file store until the host stops it or it expires. A viewer proves it holds the
 * link to read it.
 */
export function pageRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
  log,
  apiOrigin,
  join,
  pageViews: providedViews,
  pagePreviewEnabled = true,
  extension,
}: Pick<
  Services,
  | "database"
  | "verifier"
  | "limiter"
  | "stash"
  | "log"
  | "apiOrigin"
  | "join"
  | "pageViews"
  | "pagePreviewEnabled"
  | "extension"
>) {
  const views = providedViews ?? new PageViewBatcher(db, log, 0);
  const assetTokenKey = createHash("sha256")
    .update("sikemux-page-asset-download|v1|")
    .update(join.privateKey.export({ format: "der", type: "pkcs8" }))
    .digest();
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asOwner = requireIdentity(verifier, db, {
    accept: ["host", "session"],
  });
  const asUploadingHost = requireIdentity(verifier, db, {
    accept: ["host"],
    streamed: () => true,
  });
  const stored = (): StashFiles => {
    if (!stash)
      throw new ApiFailure(
        503,
        "unavailable",
        "This server keeps no shared pages.",
      );
    return stash;
  };
  const redactPreview = (settings: PageSettings): PageSettings =>
    pagePreviewEnabled
      ? settings
      : {
          ...settings,
          title: null,
          sharedBy: null,
          kind: null,
        };
  const hostKey = (c: Context<AuthEnv>) => c.get("identity").deviceKey ?? "";
  const withPending = <T extends { id: string; views: number }>(row: T): T => ({
    ...row,
    views: row.views + views.pending(row.id),
  });

  return new Hono<AuthEnv>()
    .put(
      "/:id",
      asUploadingHost,
      limit<AuthEnv>(limiter, "pages-put", 60, hostKey),
      async (c) =>
        c.json(
          withPending(
            await putPage(
              db,
              stored(),
              { userId: c.get("identity").userId, hostKey: hostKey(c) },
              pageId(c),
              redactPreview(readSettings(c)),
              Number(c.req.header("content-length") ?? 0),
              c.req.raw.body ?? (async function* () {})(),
              c.get("checkBody"),
              c.get("log"),
              extension,
            ),
          ),
        ),
    )
    .delete("/:id", asHost, perUser(limiter, "pages-stop", 120), async (c) =>
      c.json(
        withPending(
          await stopPage(db, stash, c.get("identity").userId, pageId(c)),
        ),
      ),
    )
    .patch(
      "/:id/access",
      limitBody(),
      asOwner,
      perUser(limiter, "pages-access", 120),
      async (c) => {
        const body = await readBody(c, "PageAccessUpdate");
        return c.json(
          withPending(
            await updatePageAccess(
              db,
              c.get("identity").userId,
              pageId(c),
              body,
              extension,
            ),
          ),
        );
      },
    )
    .post(
      "/:id/uploads",
      limitBody(),
      asHost,
      limit<AuthEnv>(limiter, "pages-upload-start", 60, hostKey),
      async (c) => {
        const body = await readStartUploadBody(c);
        return c.json(
          await startPageUpload(
            db,
            stored(),
            { userId: c.get("identity").userId, hostKey: hostKey(c) },
            pageId(c),
            redactPreview(body.settings),
            body.manifestSize,
            body.assets,
            extension,
          ),
        );
      },
    )
    .post(
      "/:id/uploads/:revision/commit",
      limitBody(),
      asHost,
      limit<AuthEnv>(limiter, "pages-upload-commit", 60, hostKey),
      async (c) =>
        c.json(
          withPending(
            await commitPageUpload(
              db,
              stored(),
              { userId: c.get("identity").userId, hostKey: hostKey(c) },
              pageId(c),
              revisionId(c),
              c.get("log"),
              extension,
            ),
          ),
        ),
    )
    .get(
      "/:id/state",
      asHost,
      perUser(limiter, "pages-state", 240),
      async (c) =>
        c.json(
          withPending(await pageState(db, c.get("identity").userId, pageId(c))),
        ),
    )
    .get(
      "/:id/assets/:assetId",
      limit(limiter, "pages-asset", 600, clientAddress),
      async (c) => {
        const id = pageId(c);
        const asset = assetId(c);
        const download = c.req.query("download");
        if (download !== undefined) {
          const verified = verifyAssetDownloadToken(
            assetTokenKey,
            download,
            id,
            asset,
          );
          if (!verified)
            throw new ApiFailure(
              403,
              "forbidden",
              "That asset download URL is invalid or expired.",
            );
          const row = await db
            .selectFrom("pages")
            .select(["stored_as", "access_level"])
            .where("id", "=", id)
            .where("ended_at", "is", null)
            .executeTakeFirst();
          if (!row?.stored_as || row.stored_as !== verified.storedAs)
            throw notFound("No page asset is shared under that link.");
          const isPublic = row.access_level === "public";
          const privateHeaders: Record<string, string> = !isPublic
            ? {
                "referrer-policy": "no-referrer",
                "x-robots-tag": "noindex, nofollow",
              }
            : {};
          if (!isPublic) {
            applyPrivatePageHeaders(c);
            if (verified.scope === "public") {
              throw new ApiFailure(
                403,
                "forbidden",
                "That asset download URL is invalid or expired.",
              );
            }
          }
          const parsedRange = parseByteRange(c.req.header("range"));
          if (parsedRange === "invalid")
            return c.body(null, 416, {
              "cache-control": "private, no-store",
              ...privateHeaders,
            });
          const obj = await stored().readPageAsset(
            row.stored_as,
            asset,
            parsedRange,
            c.req.raw.signal,
          );
          if (c.req.raw.signal.aborted) {
            await obj?.body.cancel().catch(() => {});
            return new Response(null, { status: 499 });
          }
          if (!obj) throw notFound("No page asset is shared under that link.");
          if (obj.status === 416) {
            await obj.body.cancel().catch(() => {});
            return c.body(null, 416, {
              ...(obj.contentRange
                ? { "content-range": obj.contentRange }
                : {}),
              "cache-control": "private, no-store",
              ...privateHeaders,
            });
          }
          const status = obj.status === 206 ? 206 : 200;
          return c.body(obj.body, status, {
            "content-type": "application/octet-stream",
            "accept-ranges": "bytes",
            ...(obj.size !== null
              ? { "content-length": String(obj.size) }
              : {}),
            ...(obj.contentRange ? { "content-range": obj.contentRange } : {}),
            "x-content-type-options": "nosniff",
            "content-security-policy": "sandbox; default-src 'none'",
            "cache-control": "private, no-store",
            ...privateHeaders,
          });
        }

        const proof = c.req.header(PAGE_HEADERS.proof) ?? "";
        if (!HEX_64.test(proof))
          throw notFound("No page is shared under that link.");
        const page = await shownPage(db, id, proof);
        const isPublic = page.accessLevel === "public";
        if (!isPublic) {
          applyPrivatePageHeaders(c);
          const viewerUserId = await resolveViewerUserId(c, verifier, db);
          await authorizePageView(db, page, viewerUserId, extension);
        }
        const store = stored();
        if (!store.hasR2)
          throw notFound("No page asset is shared under that link.");
        const ttlSeconds = isPublic
          ? ASSET_GET_PRESIGN_SECONDS
          : NON_PUBLIC_PRESIGN_SECONDS;
        const expiresAt = Date.now() + ttlSeconds * 1000;
        const url = store.hasDirectBrowserReads
          ? store.presignPageAssetGet(
              page.storedAs,
              asset,
              ttlSeconds,
              isPublic
                ? undefined
                : { responseCacheControl: "private, no-store" },
            )
          : `${apiOrigin}/v1/pages/${id}/assets/${encodeURIComponent(asset)}?download=${encodeURIComponent(
              signAssetDownloadToken(
                assetTokenKey,
                id,
                page.storedAs,
                asset,
                isPublic ? "public" : "private",
                expiresAt,
              ),
            )}`;
        if (!url) throw notFound("No page asset is shared under that link.");
        return c.json(
          {
            url,
            expiresAt,
          },
          200,
          {
            etag: `"${page.storedAs}"`,
            "cache-control": "private, no-store",
            ...(!isPublic
              ? {
                  "referrer-policy": "no-referrer",
                  "x-robots-tag": "noindex, nofollow",
                }
              : {}),
          },
        );
      },
    )
    .get(
      "/:id",
      limit(limiter, "pages-view", 120, clientAddress),
      async (c) => {
        const id = pageId(c);
        const proof = c.req.header(PAGE_HEADERS.proof) ?? "";
        if (!HEX_64.test(proof))
          throw notFound("No page is shared under that link.");
        const page = await shownPage(db, id, proof);
        const isPublic = page.accessLevel === "public";
        if (!isPublic) {
          applyPrivatePageHeaders(c);
          const viewerUserId = await resolveViewerUserId(c, verifier, db);
          await authorizePageView(db, page, viewerUserId, extension);
        }
        const etag = `"${page.storedAs}"`;
        const privateHeaders: Record<string, string> = !isPublic
          ? {
              "referrer-policy": "no-referrer",
              "x-robots-tag": "noindex, nofollow",
            }
          : {};
        if (matchesEtag(c.req.header("if-none-match"), etag)) {
          return c.body(null, 304, {
            etag,
            "cache-control": "private, no-store",
            ...privateHeaders,
          });
        }
        const directUrl = await stored().sealedPageUrl(
          page.storedAs,
          isPublic ? undefined : NON_PUBLIC_PRESIGN_SECONDS,
          isPublic ? undefined : { responseCacheControl: "private, no-store" },
        );
        if (directUrl) {
          views.record(id);
          const accept = c.req.header("accept") ?? "";
          if (accept.includes("application/vnd.sikemux.page-url+json")) {
            return c.body(JSON.stringify({ url: directUrl }), 200, {
              etag,
              "content-type":
                "application/vnd.sikemux.page-url+json; charset=utf-8",
              "x-content-type-options": "nosniff",
              "cache-control": "private, no-store",
              ...privateHeaders,
            });
          }
          return c.body(null, 302, {
            location: directUrl,
            etag,
            "cache-control": "private, no-store",
            ...privateHeaders,
          });
        }
        const stream = await stored().readSealedPage(
          page.storedAs,
          c.get("log"),
          c.req.raw.signal,
        );
        if (c.req.raw.signal.aborted) {
          await stream?.cancel().catch(() => {});
          return new Response(null, { status: 499 });
        }
        if (!stream) {
          log.error({ id }, "a shared page's file is missing");
          throw notFound("No page is shared under that link.");
        }
        views.record(id);
        return c.body(stream, 200, {
          etag,
          "content-type": "text/plain; charset=utf-8",
          "x-content-type-options": "nosniff",
          "content-security-policy": "sandbox; default-src 'none'",
          "cache-control": "private, no-store",
          ...privateHeaders,
        });
      },
    );
}
