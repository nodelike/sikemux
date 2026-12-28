import { Hono, type Context } from "hono";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import {
  ApiFailure,
  limitBody,
  notFound,
  readBody,
  readOptionalBody,
} from "../http.ts";
import { clientAddress, limit, perUser } from "../limits.ts";
import {
  createExternalRequest,
  findExternalRequestUpload,
  forwardExternalRequest,
  getExternalRequestState,
  respondExternalRequest,
  revokeExternalRequest,
  viewExternalRequest,
} from "./store.ts";

export const REQUEST_HEADERS = {
  passcode: "x-request-passcode",
} as const;

/** Allows base64-encoded uploads up to 10 MiB (~13.4 MiB JSON) plus metadata overhead. */
const RESPOND_MAX_BODY_BYTES = 16 * 1024 * 1024;

function applyPrivateSecurityHeaders(c: Context) {
  c.header("cache-control", "private, no-store");
  c.header("x-robots-tag", "noindex, nofollow");
  c.header("referrer-policy", "no-referrer");
}

function readPasscodeHeader(c: Context): string | undefined {
  const value = c.req.header(REQUEST_HEADERS.passcode);
  return value !== undefined && value.length > 0 ? value : undefined;
}

/**
 * Scoped external magic approval links (`/r/<token>`): zero login for external recipients,
 * token hashed in Postgres, optional passcode with brute-force lockout, scoped file uploads,
 * delegation-chain forwarding, and real-time webhook callbacks to owning hosts/Work items.
 */
export function externalRequestRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
  hookHosts,
  appOrigin,
}: Pick<
  Services,
  "database" | "verifier" | "limiter" | "stash" | "hookHosts" | "appOrigin"
>) {
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asOwner = requireIdentity(verifier, db, {
    accept: ["host", "session"],
  });
  const hostKey = (c: Context<AuthEnv>) => c.get("identity").deviceKey ?? "";

  return new Hono<AuthEnv>()
    .post(
      "/",
      limitBody(256 * 1024),
      asHost,
      limit<AuthEnv>(limiter, "requests-create", 60, hostKey),
      async (c) => {
        const input = await readBody(c, "ExternalRequestCreate");
        const created = await createExternalRequest(
          db,
          appOrigin,
          { userId: c.get("identity").userId, hostKey: hostKey(c) },
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(created, 201);
      },
    )
    .get(
      "/:id/state",
      asOwner,
      perUser(limiter, "requests-state", 240),
      async (c) => {
        const state = await getExternalRequestState(
          db,
          c.get("identity").userId,
          c.req.param("id") ?? "",
        );
        applyPrivateSecurityHeaders(c);
        return c.json(state);
      },
    )
    .get(
      "/:id/uploads/:uploadId",
      asOwner,
      perUser(limiter, "requests-upload-read", 120),
      async (c) => {
        if (!stash || !stash.hasKey) {
          throw new ApiFailure(
            503,
            "unavailable",
            "This server keeps no uploaded files.",
          );
        }
        const upload = await findExternalRequestUpload(
          db,
          c.get("identity").userId,
          c.req.param("id") ?? "",
          c.req.param("uploadId") ?? "",
        );
        const stream = await stash.read(
          upload.storedAs,
          c.get("log"),
          c.req.raw.signal,
        );
        if (c.req.raw.signal.aborted) {
          await stream?.cancel().catch(() => {});
          return new Response(null, { status: 499 });
        }
        if (!stream) throw notFound("That uploaded file is no longer stored.");
        let asciiFilename = "";
        for (const ch of upload.filename) {
          const code = ch.charCodeAt(0);
          asciiFilename +=
            code >= 0x20 && code <= 0x7e && ch !== '"' && ch !== "\\"
              ? ch
              : "_";
        }
        asciiFilename = asciiFilename.trim() || "attachment";
        const encodedFilename = encodeURIComponent(upload.filename).replace(
          /[!'()*]/g,
          (ch) => `%${ch.charCodeAt(0).toString(16).toUpperCase()}`,
        );
        return c.body(stream, 200, {
          "content-type": "application/octet-stream",
          "content-disposition": `attachment; filename="${asciiFilename}"; filename*=UTF-8''${encodedFilename}`,
          "x-content-type-options": "nosniff",
          "content-security-policy": "sandbox; default-src 'none'",
          "cache-control": "private, no-store",
        });
      },
    )
    .get(
      "/:token",
      limit(limiter, "requests-view", 120, clientAddress),
      async (c) => {
        const view = await viewExternalRequest(
          db,
          limiter,
          clientAddress(c),
          c.req.param("token") ?? "",
          readPasscodeHeader(c),
        );
        applyPrivateSecurityHeaders(c);
        return c.json(view);
      },
    )
    .post(
      "/:token/respond",
      limitBody(RESPOND_MAX_BODY_BYTES),
      limit(limiter, "requests-respond", 60, clientAddress),
      async (c) => {
        const input = await readBody(c, "ExternalRequestRespond");
        const result = await respondExternalRequest(
          db,
          stash,
          limiter,
          hookHosts,
          c.get("log"),
          clientAddress(c),
          c.req.param("token") ?? "",
          readPasscodeHeader(c),
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(result);
      },
    )
    .post(
      "/:token/forward",
      limitBody(),
      limit(limiter, "requests-forward", 30, clientAddress),
      async (c) => {
        const input = await readBody(c, "ExternalRequestForward");
        const result = await forwardExternalRequest(
          db,
          appOrigin,
          limiter,
          hookHosts,
          c.get("log"),
          clientAddress(c),
          c.req.param("token") ?? "",
          readPasscodeHeader(c),
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(result, 201);
      },
    )
    .post(
      "/:token/revoke",
      limitBody(),
      asOwner,
      perUser(limiter, "requests-revoke", 120),
      async (c) => {
        const input = await readOptionalBody(c, "ExternalRequestRevoke");
        const result = await revokeExternalRequest(
          db,
          c.get("identity").userId,
          c.req.param("token") ?? "",
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(result);
      },
    );
}
