import type { ExternalRequestViewer } from "@sikemux/protocol";
import { Hono, type Context } from "hono";

import type { Services } from "../app.ts";
import { optionalIdentity, requireIdentity, type AuthEnv } from "../auth.ts";
import {
  ApiFailure,
  limitBody,
  notFound,
  readBody,
  readOptionalBody,
  type Env,
} from "../http.ts";
import { clientAddress, limit, perUser } from "../limits.ts";
import type { StashFiles } from "../stash/files.ts";
import {
  createExternalRequest,
  findExternalRequestThreadFile,
  findExternalRequestUpload,
  forwardExternalRequest,
  getExternalRequestState,
  postExternalRequestSenderMessage,
  respondExternalRequest,
  revokeExternalRequest,
  updateExternalRequestStatus,
  viewExternalRequest,
  type StoredRequestUpload,
} from "./store.ts";

export const REQUEST_HEADERS = {
  passcode: "x-request-passcode",
} as const;

/** Allows 5 × 10 MiB atomic uploads (base64 + AEAD + sealed metadata ≈ 70 MiB JSON) on create, respond, and sender posts. */
const UPLOAD_BODY_MAX_BYTES = 72 * 1024 * 1024;

function applyPrivateSecurityHeaders(c: Context) {
  c.header("cache-control", "private, no-store");
  c.header("x-robots-tag", "noindex, nofollow");
  c.header("referrer-policy", "no-referrer");
}

function readPasscodeHeader(c: Context): string | undefined {
  const value = c.req.header(REQUEST_HEADERS.passcode);
  return value !== undefined && value.length > 0 ? value : undefined;
}

async function streamStoredUpload<E extends Env>(
  c: Context<E>,
  stash: StashFiles | null,
  upload: StoredRequestUpload,
) {
  if (!stash || !stash.hasKey) {
    throw new ApiFailure(
      503,
      "unavailable",
      "This server keeps no uploaded files.",
    );
  }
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
      code >= 0x20 && code <= 0x7e && ch !== '"' && ch !== "\\" ? ch : "_";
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
    "x-robots-tag": "noindex, nofollow",
    "referrer-policy": "no-referrer",
  });
}

/**
 * Scoped external magic approval links (`/r/<token>`): zero login for external recipients,
 * token hashed in Postgres, optional passcode with brute-force lockout, full `#key` E2EE
 * threads and attachments, delegation-chain forwarding, and real-time webhook callbacks.
 */
export function externalRequestRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
  hookHosts,
  appOrigin,
  clerk,
  identityDirectory,
}: Pick<
  Services,
  | "database"
  | "verifier"
  | "limiter"
  | "stash"
  | "hookHosts"
  | "appOrigin"
  | "clerk"
  | "identityDirectory"
>) {
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asOwner = requireIdentity(verifier, db, {
    accept: ["host", "session"],
  });
  const directory = identityDirectory ?? clerk;
  const hostKey = (c: Context<AuthEnv>) => c.get("identity").deviceKey ?? "";

  async function resolveOptionalViewer<E extends Env>(
    c: Context<E>,
  ): Promise<ExternalRequestViewer | undefined> {
    if (!c.req.header("authorization")) return undefined;
    try {
      const identity = await optionalIdentity(c, verifier, db);
      if (!identity || identity.via !== "session") return undefined;
      let profile: { name?: string | null; imageUrl?: string | null } | null =
        null;
      if (directory) {
        try {
          profile = await directory.profile(identity.userId);
        } catch {
          profile = null;
        }
      }
      return {
        signedIn: true,
        ...(profile?.name ? { name: profile.name } : {}),
        ...(profile?.imageUrl ? { imageUrl: profile.imageUrl } : {}),
      };
    } catch {
      return undefined;
    }
  }

  return new Hono<AuthEnv>()
    .post(
      "/",
      limitBody(UPLOAD_BODY_MAX_BYTES),
      asHost,
      limit<AuthEnv>(limiter, "requests-create", 60, hostKey),
      async (c) => {
        const input = await readBody(c, "ExternalRequestCreate");
        const created = await createExternalRequest(
          db,
          stash,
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
    .post(
      "/:id/messages",
      limitBody(UPLOAD_BODY_MAX_BYTES),
      asOwner,
      perUser(limiter, "requests-sender-message", 120),
      async (c) => {
        const input = await readBody(c, "ExternalRequestSenderMessage");
        const posted = await postExternalRequestSenderMessage(
          db,
          stash,
          c.get("identity").userId,
          c.req.param("id") ?? "",
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(posted, 201);
      },
    )
    .patch(
      "/:id/status",
      limitBody(),
      asOwner,
      perUser(limiter, "requests-status", 120),
      async (c) => {
        const input = await readBody(c, "ExternalRequestAgentStatusUpdate");
        const updated = await updateExternalRequestStatus(
          db,
          c.get("identity").userId,
          c.req.param("id") ?? "",
          input,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(updated);
      },
    )
    .get(
      "/:id/uploads/:uploadId",
      asOwner,
      perUser(limiter, "requests-upload-read", 120),
      async (c) => {
        const upload = await findExternalRequestUpload(
          db,
          c.get("identity").userId,
          c.req.param("id") ?? "",
          c.req.param("uploadId") ?? "",
        );
        return streamStoredUpload(c, stash, upload);
      },
    )
    .get(
      "/:token/files/:uploadId",
      limit(limiter, "requests-file-read", 120, clientAddress),
      async (c) => {
        const upload = await findExternalRequestThreadFile(
          db,
          limiter,
          clientAddress(c),
          c.req.param("token") ?? "",
          readPasscodeHeader(c),
          c.req.param("uploadId") ?? "",
        );
        return streamStoredUpload(c, stash, upload);
      },
    )
    .get(
      "/:token",
      limit(limiter, "requests-view", 120, clientAddress),
      async (c) => {
        const viewer = await resolveOptionalViewer(c);
        const view = await viewExternalRequest(
          db,
          limiter,
          clientAddress(c),
          c.req.param("token") ?? "",
          readPasscodeHeader(c),
          viewer,
        );
        applyPrivateSecurityHeaders(c);
        return c.json(view);
      },
    )
    .post(
      "/:token/respond",
      limitBody(UPLOAD_BODY_MAX_BYTES),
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
