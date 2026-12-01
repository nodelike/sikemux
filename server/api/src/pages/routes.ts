import type { Context } from "hono";
import { Hono } from "hono";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import { ApiFailure, badRequest, limitBody, notFound } from "../http.ts";
import { clientAddress, limit, perUser } from "../limits.ts";
import { PAGE_ASSET_ID, type StashFiles } from "../stash/files.ts";
import { plainName, plainTitle } from "./preview/words.ts";
import {
  ASSET_GET_PRESIGN_SECONDS,
  commitPageUpload,
  MAX_PAGE_DAYS,
  PageViewBatcher,
  pageState,
  putPage,
  shownPage,
  startPageUpload,
  stopPage,
  type PageSettings,
  type PageUploadAsset,
} from "./store.ts";

export const PAGE_ID = /^[A-Za-z0-9_-]{22}$/;
const HEX_64 = /^[0-9a-f]{64}$/;
/** How far a host's clock may run ahead when it sets the longest expiry. */
const CLOCK_SLACK_MS = 60_000;

export const PAGE_HEADERS = {
  viewerCheck: "x-page-viewer-check",
  anyone: "x-page-anyone",
  expires: "x-page-expires",
  title: "x-page-title",
  sharedBy: "x-page-shared-by",
  proof: "x-page-proof",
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
  const anyone = c.req.header(PAGE_HEADERS.anyone);
  if (anyone !== "true" && anyone !== "false")
    throw badRequest("X-Page-Anyone is true or false.");
  const expires = Number(c.req.header(PAGE_HEADERS.expires) ?? NaN);
  const now = Date.now();
  if (
    !Number.isSafeInteger(expires) ||
    expires <= now ||
    expires > now + MAX_PAGE_DAYS * 86_400_000 + CLOCK_SLACK_MS
  )
    throw badRequest(
      `X-Page-Expires is a time in Unix milliseconds, within ${MAX_PAGE_DAYS} days from now.`,
    );
  const title = readText(c, PAGE_HEADERS.title);
  const sharedBy = readText(c, PAGE_HEADERS.sharedBy);
  return {
    viewerCheck,
    anyone: anyone === "true",
    expiresAt: new Date(expires),
    title: title && plainTitle(title),
    sharedBy: sharedBy && plainName(sharedBy),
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
  if (typeof body.anyone !== "boolean")
    throw badRequest("anyone must be a boolean.");
  const expires = typeof body.expiresAt === "number" ? body.expiresAt : NaN;
  const now = Date.now();
  if (
    !Number.isSafeInteger(expires) ||
    expires <= now ||
    expires > now + MAX_PAGE_DAYS * 86_400_000 + CLOCK_SLACK_MS
  )
    throw badRequest(
      `expiresAt is a time in Unix milliseconds, within ${MAX_PAGE_DAYS} days from now.`,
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
      anyone: body.anyone,
      expiresAt: new Date(expires),
      title,
      sharedBy,
    },
    manifestSize,
    assets,
  };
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

/**
 * Pages hosts share: each one sealed with the key in its link, kept in the stash's encrypted file
 * store until the host stops it or it expires. A viewer proves it holds the link to read it.
 */
export function pageRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
  log,
  pageViews: providedViews,
}: Pick<
  Services,
  "database" | "verifier" | "limiter" | "stash" | "log" | "pageViews"
>) {
  const views = providedViews ?? new PageViewBatcher(db, log, 0);
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asUploadingHost = requireIdentity(verifier, db, {
    accept: ["host"],
    streamed: () => true,
  });
  const signedIn = requireIdentity(verifier, db);
  const stored = (): StashFiles => {
    if (!stash)
      throw new ApiFailure(
        503,
        "unavailable",
        "This server keeps no shared pages.",
      );
    return stash;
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
              readSettings(c),
              Number(c.req.header("content-length") ?? 0),
              c.req.raw.body ?? (async function* () {})(),
              c.get("checkBody"),
              c.get("log"),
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
            body.settings,
            body.manifestSize,
            body.assets,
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
        const proof = c.req.header(PAGE_HEADERS.proof) ?? "";
        if (!HEX_64.test(proof))
          throw notFound("No page is shared under that link.");
        const page = await shownPage(db, id, proof);
        if (!page.anyone) await signedIn(c, async () => {});
        const url = stored().presignPageAssetGet(
          page.storedAs,
          asset,
          ASSET_GET_PRESIGN_SECONDS,
        );
        if (!url) throw notFound("No page asset is shared under that link.");
        return c.json(
          {
            url,
            expiresAt: Date.now() + ASSET_GET_PRESIGN_SECONDS * 1000,
          },
          200,
          {
            etag: `"${page.storedAs}"`,
            "cache-control": "private, no-store",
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
        if (!page.anyone) await signedIn(c, async () => {});
        const etag = `"${page.storedAs}"`;
        if (matchesEtag(c.req.header("if-none-match"), etag)) {
          return c.body(null, 304, {
            etag,
            "cache-control": "private, no-store",
          });
        }
        const directUrl = await stored().sealedPageUrl(page.storedAs);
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
            });
          }
          return c.body(null, 302, {
            location: directUrl,
            etag,
            "cache-control": "private, no-store",
          });
        }
        const stream = await stored().read(page.storedAs, c.get("log"));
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
        });
      },
    );
}
