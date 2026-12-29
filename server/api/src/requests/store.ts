import { createHash, randomBytes, scrypt, timingSafeEqual } from "node:crypto";
import type {
  ExternalRequestAction,
  ExternalRequestCreate,
  ExternalRequestCreated,
  ExternalRequestDelegationHop,
  ExternalRequestForward,
  ExternalRequestForwardResult,
  ExternalRequestPolicy,
  ExternalRequestRespond,
  ExternalRequestRespondResult,
  ExternalRequestRevoke,
  ExternalRequestRevokeResult,
  ExternalRequestState,
  ExternalRequestStatus,
  ExternalRequestUploadInfo,
  ExternalRequestView,
} from "@sikemux/protocol";
import { sealHookPayload } from "@sikemux/protocol/hook-seal";
import { sql, type Kysely, type Transaction } from "kysely";

import { holdStanding } from "../auth.ts";
import type { Tables } from "../db.ts";
import { signInOf } from "../devices/register.ts";
import type { HookHosts } from "../hooks/hosts.ts";
import { HOOK_OPTIONS } from "../hooks/options.ts";
import { isAuthorizedScope } from "../hooks/routes.ts";
import {
  ApiFailure,
  badRequest,
  conflict,
  forbidden,
  notFound,
} from "../http.ts";
import type { RateLimiter } from "../limits.ts";
import type { Logger } from "../log.ts";
import {
  removeStashFiles,
  type StashFiles,
  type StashTarget,
} from "../stash/files.ts";

export const REQUEST_ID_RE = /^[A-Za-z0-9_-]{22}$/;
export const REQUEST_TOKEN_RE = /^[A-Za-z0-9_-]{32,128}$/;

export const DEFAULT_TTL_SECONDS = 7 * 24 * 60 * 60;
export const MAX_TTL_SECONDS = 90 * 24 * 60 * 60;
export const MIN_TTL_SECONDS = 60;
export const DEFAULT_MAX_UPLOAD_BYTES = 10 * 1024 * 1024;
export const HARD_MAX_UPLOAD_BYTES = 10 * 1024 * 1024;
export const DEFAULT_MAX_UPLOADS = 5;
export const DEFAULT_MAX_FORWARD_DEPTH = 3;
export const MAX_LIVE_REQUESTS = 200;
export const MAX_PASSCODE_FAILURES = 5;
export const PASSCODE_LOCKOUT_SECONDS = 15 * 60;
const PASSCODE_IP_LIMIT_PER_MIN = 20;
const PASSCODE_TOKEN_LIMIT_PER_MIN = 10;
const KEPT_AFTER_DAYS = 30;

const ALL_ACTIONS: readonly ExternalRequestAction[] = [
  "approve",
  "request_changes",
  "upload",
  "forward",
];

function sha256Buffer(value: string): Buffer {
  return createHash("sha256").update(value, "utf8").digest();
}

function sha256Hex(value: Buffer): string {
  return createHash("sha256").update(value).digest("hex");
}

function newId(): string {
  return randomBytes(16).toString("base64url");
}

function newToken(): string {
  return randomBytes(32).toString("base64url");
}

function scryptDerived(passcode: string, salt: Buffer): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    scrypt(passcode, salt, 32, { N: 16384, r: 8, p: 1 }, (err, derived) => {
      if (err) reject(err);
      else resolve(derived);
    });
  });
}

export async function hashPasscode(passcode: string): Promise<string> {
  const salt = randomBytes(16);
  const derived = await scryptDerived(passcode, salt);
  return `scrypt$${salt.toString("hex")}$${derived.toString("hex")}`;
}

export async function verifyPasscode(
  passcode: string,
  stored: string,
): Promise<boolean> {
  const parts = stored.split("$");
  if (parts.length !== 3 || parts[0] !== "scrypt") return false;
  const [, saltHex, derivedHex] = parts;
  if (!saltHex || !derivedHex) return false;
  const salt = Buffer.from(saltHex, "hex");
  const expected = Buffer.from(derivedHex, "hex");
  if (salt.length !== 16 || expected.length !== 32) return false;
  const actual = await scryptDerived(passcode, salt);
  return timingSafeEqual(actual, expected);
}

async function lockRequestChain(
  trx: Transaction<Tables>,
  rootRequestId: string,
): Promise<void> {
  await sql`select pg_advisory_xact_lock(hashtext(${`external_request:${rootRequestId}`}))`.execute(
    trx,
  );
}

function sanitizeOptionalText(
  raw: string | undefined,
  maxLen: number,
): string | null {
  if (raw === undefined) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  return trimmed.slice(0, maxLen);
}

function sanitizeFilename(raw: string): string {
  const leaf = raw.replace(/\\/g, "/").split("/").pop() ?? "";
  let base = "";
  for (const ch of leaf) {
    const code = ch.charCodeAt(0);
    if (code >= 0x20 && code !== 0x7f) base += ch;
  }
  base = base.trim();
  if (!base || base === "." || base === "..")
    throw badRequest("upload.filename must be a valid filename.");
  const cleaned = base.replace(/^\.+/, "");
  if (!cleaned)
    throw badRequest("upload.filename must contain visible characters.");
  return cleaned.slice(0, 200);
}

function normalizeActions(
  raw: readonly ExternalRequestAction[] | undefined,
): ExternalRequestAction[] {
  if (!raw || raw.length === 0) return [...ALL_ACTIONS];
  const unique = [...new Set(raw)];
  if (unique.length === 0)
    throw badRequest("allowedActions must contain at least one action.");
  return unique;
}

function parseDelegationChain(raw: unknown): ExternalRequestDelegationHop[] {
  if (!Array.isArray(raw)) return [];
  return raw as ExternalRequestDelegationHop[];
}

function effectiveStatus(row: {
  status: ExternalRequestStatus;
  expires_at: Date;
  revoked_at: Date | null;
}): ExternalRequestStatus {
  if (row.status === "forwarded") return "forwarded";
  if (row.status === "revoked" || row.revoked_at !== null) return "revoked";
  if (row.status === "pending" && row.expires_at.getTime() <= Date.now()) {
    return "expired";
  }
  return row.status;
}

function assertTokenUsable(row: {
  status: ExternalRequestStatus;
  expires_at: Date;
  revoked_at: Date | null;
}): void {
  const status = effectiveStatus(row);
  if (status === "revoked") {
    throw new ApiFailure(
      410,
      "not_found",
      "This request link has been revoked.",
    );
  }
  if (status === "forwarded") {
    throw new ApiFailure(
      410,
      "not_found",
      "This request link has been forwarded to another recipient.",
    );
  }
  if (status === "expired") {
    throw new ApiFailure(410, "not_found", "This request link has expired.");
  }
}

async function checkPasscodeGate(
  db: Kysely<Tables>,
  limiter: RateLimiter,
  ip: string,
  row: {
    id: string;
    passcode_hash: string | null;
    passcode_failures: number;
    passcode_locked_until: Date | null;
  },
  supplied: string | undefined,
): Promise<"unlocked" | "locked"> {
  if (!row.passcode_hash) return "unlocked";
  if (supplied === undefined) return "locked";

  const now = new Date();
  if (row.passcode_locked_until && row.passcode_locked_until > now) {
    const retryAfter = Math.max(
      1,
      Math.ceil((row.passcode_locked_until.getTime() - now.getTime()) / 1000),
    );
    throw new ApiFailure(
      429,
      "rate_limited",
      "Too many incorrect passcode attempts. Try again later.",
      {},
      retryAfter,
    );
  }
  if (
    !limiter.allow(`req-passcode-ip:${ip}`, PASSCODE_IP_LIMIT_PER_MIN) ||
    !limiter.allow(`req-passcode-id:${row.id}`, PASSCODE_TOKEN_LIMIT_PER_MIN)
  ) {
    throw new ApiFailure(
      429,
      "rate_limited",
      "Too many passcode attempts. Try again in a minute.",
      {},
      60,
    );
  }

  if (!(await verifyPasscode(supplied, row.passcode_hash))) {
    const updated = await db
      .updateTable("external_requests")
      .set({
        passcode_failures: sql<number>`case when passcode_locked_until is not null and passcode_locked_until <= now() then 1 else passcode_failures + 1 end`,
        passcode_locked_until: sql<Date | null>`case when (case when passcode_locked_until is not null and passcode_locked_until <= now() then 1 else passcode_failures + 1 end) >= ${MAX_PASSCODE_FAILURES} then now() + make_interval(secs => ${PASSCODE_LOCKOUT_SECONDS}) else null end`,
        updated_at: sql<Date>`now()`,
      })
      .where("id", "=", row.id)
      .where((eb) =>
        eb.or([
          eb("passcode_locked_until", "is", null),
          eb("passcode_locked_until", "<=", sql<Date>`now()`),
        ]),
      )
      .returning(["passcode_failures", "passcode_locked_until"])
      .executeTakeFirst();
    if (
      !updated ||
      (updated.passcode_failures >= MAX_PASSCODE_FAILURES &&
        updated.passcode_locked_until)
    ) {
      throw new ApiFailure(
        429,
        "rate_limited",
        "Too many incorrect passcode attempts. Try again later.",
        {},
        PASSCODE_LOCKOUT_SECONDS,
      );
    }
    throw forbidden("Incorrect passcode.");
  }

  const unlocked = await db
    .updateTable("external_requests")
    .set({
      passcode_failures: 0,
      passcode_locked_until: null,
      updated_at: sql<Date>`now()`,
    })
    .where("id", "=", row.id)
    .where((eb) =>
      eb.or([
        eb("passcode_locked_until", "is", null),
        eb("passcode_locked_until", "<=", sql<Date>`now()`),
      ]),
    )
    .returning("id")
    .executeTakeFirst();
  if (!unlocked) {
    throw new ApiFailure(
      429,
      "rate_limited",
      "Too many incorrect passcode attempts. Try again later.",
      {},
      PASSCODE_LOCKOUT_SECONDS,
    );
  }
  return "unlocked";
}

function decodeUploadBase64(contentBase64: string, maxBytes: number): Buffer {
  const cleaned = contentBase64.replace(/\s+/g, "");
  if (!cleaned || !/^[A-Za-z0-9+/]+={0,2}$/.test(cleaned)) {
    throw badRequest("upload.contentBase64 must be valid base64.");
  }
  // Quick upper bound before decoding to avoid unnecessary allocations.
  const approxBytes = Math.floor((cleaned.length * 3) / 4);
  if (approxBytes > maxBytes + 3) {
    throw new ApiFailure(
      413,
      "payload_too_large",
      `Uploaded files are limited to ${maxBytes} bytes.`,
    );
  }
  const bytes = Buffer.from(cleaned, "base64");
  if (bytes.length === 0) throw badRequest("Uploaded file must not be empty.");
  if (bytes.length > maxBytes) {
    throw new ApiFailure(
      413,
      "payload_too_large",
      `Uploaded files are limited to ${maxBytes} bytes.`,
    );
  }
  return bytes;
}

async function loadResponsesAndUploads(db: Kysely<Tables>, requestId: string) {
  const [responseRows, uploadRows] = await Promise.all([
    db
      .selectFrom("external_request_responses")
      .select([
        "id",
        "action",
        "actor_name",
        "comment",
        "metadata",
        "created_at",
      ])
      .where("request_id", "=", requestId)
      .orderBy("created_at", "asc")
      .execute(),
    db
      .selectFrom("external_request_uploads")
      .select([
        "id",
        "response_id",
        "filename",
        "content_type",
        "size",
        "sha256",
        "created_at",
      ])
      .where("request_id", "=", requestId)
      .orderBy("created_at", "asc")
      .execute(),
  ]);

  const uploadsByResponse = new Map<string, ExternalRequestUploadInfo>();
  const uploads: ExternalRequestUploadInfo[] = uploadRows.map((row) => {
    const info: ExternalRequestUploadInfo = {
      id: row.id,
      filename: row.filename,
      contentType: row.content_type,
      size: row.size,
      sha256: row.sha256,
      uploadedAt: row.created_at.toISOString(),
    };
    if (row.response_id) uploadsByResponse.set(row.response_id, info);
    return info;
  });

  const responses = responseRows.map((row) => {
    const upload = uploadsByResponse.get(row.id);
    const meta =
      row.metadata && typeof row.metadata === "object"
        ? (row.metadata as Record<string, unknown>)
        : {};
    const forwardedToLabel =
      typeof meta.forwardedToLabel === "string"
        ? meta.forwardedToLabel
        : undefined;
    return {
      id: row.id,
      action: row.action,
      ...(row.actor_name ? { actorName: row.actor_name } : {}),
      ...(row.comment ? { comment: row.comment } : {}),
      ...(upload ? { upload } : {}),
      ...(forwardedToLabel ? { forwardedToLabel } : {}),
      respondedAt: row.created_at.toISOString(),
    };
  });

  return { responses, uploads };
}

async function dispatchRequestCallback(
  db: Kysely<Tables>,
  hookHosts: HookHosts,
  log: Logger,
  hookId: string | null,
  eventName: string,
  payload: Record<string, unknown>,
): Promise<void> {
  if (!hookId) return;
  try {
    const hook = await db
      .selectFrom("hooks")
      .select([
        "id",
        "host_key",
        "scope_id",
        "seal_pubkey_id",
        "seal_pubkey",
        "required_capabilities",
        "ttl_seconds",
      ])
      .where("id", "=", hookId)
      .executeTakeFirst();
    if (!hook) return;

    const rawBody = Buffer.from(JSON.stringify(payload), "utf8");
    const headers = [
      { name: "content-type", value: "application/json" },
      { name: "x-sikemux-event", value: eventName },
      { name: "x-sikemux-trust", value: "untrusted_external" },
    ];
    let storedHeaders = JSON.stringify(headers);
    let storedBody: Buffer = rawBody;
    let sealedPayload: string | null = null;
    let payloadBytes = rawBody.length;

    if (hook.seal_pubkey) {
      const plaintext = Buffer.from(
        JSON.stringify({
          method: "post",
          headers,
          query: "",
          body: rawBody.toString("base64"),
        }),
        "utf8",
      );
      try {
        sealedPayload = sealHookPayload(plaintext, hook.seal_pubkey, {
          hookId: hook.id,
          scopeId: hook.scope_id ?? "legacy",
          sealPubkeyId: hook.seal_pubkey_id ?? "v1",
        });
      } finally {
        plaintext.fill(0);
      }
      storedHeaders = "[]";
      storedBody = Buffer.alloc(0);
      payloadBytes = sealedPayload.length;
    }

    const requiredCaps = hook.required_capabilities ?? [];
    await db.transaction().execute(async (trx) => {
      if (hook.scope_id) {
        await sql`select pg_advisory_xact_lock(hashtext(${`hook_queue:${hook.scope_id}`}))`.execute(
          trx,
        );
        const waiting = await trx
          .selectFrom("hook_deliveries")
          .select((eb) => [
            eb.fn.countAll<string>().as("count"),
            sql<string>`coalesce(sum(length(body) + coalesce(length(sealed_payload), 0)), 0)`.as(
              "bytes",
            ),
          ])
          .where("scope_id", "=", hook.scope_id)
          .where("status", "in", ["queued", "leased", "waiting_capability"])
          .executeTakeFirstOrThrow();
        if (
          Number(waiting.count) >= HOOK_OPTIONS.waitingPerScope ||
          Number(waiting.bytes) + payloadBytes >
            HOOK_OPTIONS.waitingBytesPerScope
        ) {
          log.warn(
            { hookId: hook.id, scopeId: hook.scope_id },
            "external request callback dropped because scope webhook queue is full",
          );
          return;
        }
        const initialStatus = hookHosts.hasCapableHost(
          hook.scope_id,
          requiredCaps,
        )
          ? ("queued" as const)
          : ("waiting_capability" as const);
        await trx
          .insertInto("hook_deliveries")
          .values({
            hook_id: hook.id,
            host_key: hook.host_key,
            scope_id: hook.scope_id,
            status: initialStatus,
            required_capabilities: requiredCaps,
            sealed_payload: sealedPayload,
            expires_at: sql<Date>`now() + make_interval(secs => ${hook.ttl_seconds})`,
            method: "post",
            headers: storedHeaders,
            query: "",
            body: storedBody,
          })
          .execute();
      } else {
        const waiting = await trx
          .selectFrom("hook_deliveries")
          .select((eb) => [
            eb.fn.countAll<string>().as("count"),
            sql<string>`coalesce(sum(length(body) + coalesce(length(sealed_payload), 0)), 0)`.as(
              "bytes",
            ),
          ])
          .$if(hook.host_key !== null, (q) =>
            q.where("host_key", "=", hook.host_key),
          )
          .$if(hook.host_key === null, (q) => q.where("hook_id", "=", hook.id))
          .executeTakeFirstOrThrow();
        if (
          Number(waiting.count) >= HOOK_OPTIONS.waitingPerHost ||
          Number(waiting.bytes) + payloadBytes >
            HOOK_OPTIONS.waitingBytesPerHost
        ) {
          log.warn(
            { hookId: hook.id },
            "external request callback dropped because host webhook queue is full",
          );
          return;
        }
        await trx
          .insertInto("hook_deliveries")
          .values({
            hook_id: hook.id,
            host_key: hook.host_key,
            scope_id: null,
            status: "queued",
            required_capabilities: [],
            sealed_payload: sealedPayload,
            expires_at: sql<Date>`now() + make_interval(secs => ${hook.ttl_seconds})`,
            method: "post",
            headers: storedHeaders,
            query: "",
            body: storedBody,
          })
          .execute();
      }
    });

    if (hook.scope_id) {
      hookHosts.wakeScope(hook.scope_id, hook.host_key, requiredCaps);
    } else if (hook.host_key) {
      hookHosts.wake(hook.host_key);
    }
  } catch (error) {
    log.warn(
      { err: error, hookId, eventName },
      "could not enqueue external request callback",
    );
  }
}

export async function createExternalRequest(
  db: Kysely<Tables>,
  appOrigin: string,
  { userId, hostKey }: { userId: string; hostKey: string },
  input: ExternalRequestCreate,
): Promise<ExternalRequestCreated> {
  const title = input.title.trim();
  if (!title) throw badRequest("title must not be empty.");
  const allowedActions = normalizeActions(input.allowedActions);
  const responsePolicy: ExternalRequestPolicy =
    input.responsePolicy ?? "single_use";
  const ttlSeconds = input.ttlSeconds ?? DEFAULT_TTL_SECONDS;
  if (ttlSeconds < MIN_TTL_SECONDS || ttlSeconds > MAX_TTL_SECONDS) {
    throw badRequest(
      `ttlSeconds must be between ${MIN_TTL_SECONDS} and ${MAX_TTL_SECONDS}.`,
    );
  }
  const maxUploadBytes = input.maxUploadBytes ?? DEFAULT_MAX_UPLOAD_BYTES;
  if (maxUploadBytes > HARD_MAX_UPLOAD_BYTES) {
    throw badRequest(`maxUploadBytes may be at most ${HARD_MAX_UPLOAD_BYTES}.`);
  }
  const maxUploads = input.maxUploads ?? DEFAULT_MAX_UPLOADS;
  const maxForwardDepth = input.maxForwardDepth ?? DEFAULT_MAX_FORWARD_DEPTH;

  if (input.scopeId !== undefined) {
    const allowed = await isAuthorizedScope(db, input.scopeId, userId);
    if (!allowed)
      throw forbidden("You are not an active member of this scope.");
  }

  const passcodeHash =
    input.passcode !== undefined ? await hashPasscode(input.passcode) : null;
  const id = newId();
  const rawToken = newToken();
  const tokenHash = sha256Buffer(rawToken);
  const expiresAt = new Date(Date.now() + ttlSeconds * 1000);

  const row = await db.transaction().execute(async (trx) => {
    await holdStanding(trx, userId, { exclusive: true });
    await signInOf(trx, userId, hostKey);

    if (input.pageId !== undefined) {
      const page = await trx
        .selectFrom("pages")
        .select(["user_id", "ended_at", "access_level"])
        .where("id", "=", input.pageId)
        .executeTakeFirst();
      if (!page || page.user_id !== userId)
        throw forbidden("The attached page does not belong to this account.");
      if (page.ended_at !== null)
        throw badRequest("The attached shared page has already ended.");
      if (page.access_level !== "public")
        throw new ApiFailure(
          400,
          "attached_page_not_public",
          "Org-only or project-scoped shared pages cannot be attached to an external request link. Switch the page to public first or share a public copy.",
        );
    }

    if (input.hookId !== undefined) {
      const hook = await trx
        .selectFrom("hooks")
        .select(["user_id", "host_key", "scope_id"])
        .where("id", "=", input.hookId)
        .executeTakeFirst();
      if (!hook) throw badRequest("The attached webhook does not exist.");
      const ownsHook =
        hook.user_id === userId ||
        hook.host_key === hostKey ||
        (hook.scope_id !== null &&
          (await isAuthorizedScope(trx, hook.scope_id, userId)));
      if (!ownsHook)
        throw forbidden("The attached webhook does not belong to this host.");
    }

    const { live } = await trx
      .selectFrom("external_requests")
      .select((eb) => eb.fn.countAll<string>().as("live"))
      .where("user_id", "=", userId)
      .where("status", "=", "pending")
      .where("revoked_at", "is", null)
      .where("expires_at", ">", new Date())
      .executeTakeFirstOrThrow();
    if (Number(live) >= MAX_LIVE_REQUESTS) {
      throw conflict(
        `An account may have at most ${MAX_LIVE_REQUESTS} active external requests at once.`,
      );
    }

    return trx
      .insertInto("external_requests")
      .values({
        id,
        token_sha256: tokenHash,
        user_id: userId,
        host_key: hostKey,
        scope_id: input.scopeId ?? null,
        hook_id: input.hookId ?? null,
        page_id: input.pageId ?? null,
        title: title.slice(0, 200),
        summary: sanitizeOptionalText(input.summary, 16384),
        question: sanitizeOptionalText(input.question, 4096),
        payload_sealed: sanitizeOptionalText(input.payloadSealed, 131072),
        sender_label: sanitizeOptionalText(input.senderLabel, 120),
        recipient_label: sanitizeOptionalText(input.recipientLabel, 120),
        allowed_actions: allowedActions,
        response_policy: responsePolicy,
        passcode_hash: passcodeHash,
        max_upload_bytes: maxUploadBytes,
        max_uploads: maxUploads,
        max_forward_depth: maxForwardDepth,
        root_request_id: id,
        parent_request_id: null,
        delegation_chain: "[]",
        status: "pending",
        expires_at: expiresAt,
      })
      .returning([
        "id",
        "status",
        "title",
        "response_policy",
        "allowed_actions",
        "max_upload_bytes",
        "max_uploads",
        "max_forward_depth",
        "page_id",
        "hook_id",
        "expires_at",
        "created_at",
      ])
      .executeTakeFirstOrThrow();
  });

  return {
    id: row.id,
    token: rawToken,
    url: `${appOrigin}/r/${rawToken}`,
    status: row.status,
    title: row.title,
    responsePolicy: row.response_policy,
    allowedActions: row.allowed_actions,
    passcodeRequired: passcodeHash !== null,
    maxUploadBytes: row.max_upload_bytes,
    maxUploads: row.max_uploads,
    maxForwardDepth: row.max_forward_depth,
    ...(row.page_id ? { pageId: row.page_id } : {}),
    ...(row.hook_id ? { hookId: row.hook_id } : {}),
    expiresAt: row.expires_at.toISOString(),
    createdAt: row.created_at.toISOString(),
  };
}

export async function viewExternalRequest(
  db: Kysely<Tables>,
  limiter: RateLimiter,
  ip: string,
  token: string,
  passcode: string | undefined,
): Promise<ExternalRequestView> {
  if (!REQUEST_TOKEN_RE.test(token))
    throw notFound("No request matches that link.");

  const row = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "status",
      "title",
      "summary",
      "question",
      "payload_sealed",
      "page_id",
      "sender_label",
      "recipient_label",
      "allowed_actions",
      "response_policy",
      "passcode_hash",
      "passcode_failures",
      "passcode_locked_until",
      "max_upload_bytes",
      "max_uploads",
      "upload_count",
      "forward_depth",
      "max_forward_depth",
      "delegation_chain",
      "expires_at",
      "revoked_at",
    ])
    .where("token_sha256", "=", sha256Buffer(token))
    .executeTakeFirst();
  if (!row) throw notFound("No request matches that link.");
  assertTokenUsable(row);

  const gate = await checkPasscodeGate(db, limiter, ip, row, passcode);
  if (gate === "locked") {
    return {
      id: row.id,
      locked: true,
      status: effectiveStatus(row),
      title: row.title,
      ...(row.sender_label ? { senderLabel: row.sender_label } : {}),
      passcodeRequired: true,
      expiresAt: row.expires_at.toISOString(),
    };
  }

  await db
    .updateTable("external_requests")
    .set({ views: sql<number>`views + 1` })
    .where("id", "=", row.id)
    .execute();

  const { responses, uploads } = await loadResponsesAndUploads(db, row.id);
  const status = effectiveStatus(row);
  const alreadyDecided =
    row.response_policy === "single_use" &&
    (status === "approved" || status === "changes_requested");
  const canRespond =
    !alreadyDecided &&
    status !== "revoked" &&
    status !== "forwarded" &&
    status !== "expired";
  const canForward =
    canRespond &&
    row.allowed_actions.includes("forward") &&
    row.forward_depth < row.max_forward_depth;

  return {
    id: row.id,
    locked: false,
    status,
    title: row.title,
    ...(row.sender_label ? { senderLabel: row.sender_label } : {}),
    ...(row.recipient_label ? { recipientLabel: row.recipient_label } : {}),
    passcodeRequired: row.passcode_hash !== null,
    expiresAt: row.expires_at.toISOString(),
    ...(row.summary ? { summary: row.summary } : {}),
    ...(row.question ? { question: row.question } : {}),
    ...(row.payload_sealed ? { payloadSealed: row.payload_sealed } : {}),
    ...(row.page_id ? { pageId: row.page_id } : {}),
    allowedActions: row.allowed_actions,
    responsePolicy: row.response_policy,
    canRespond,
    canForward,
    maxUploadBytes: row.max_upload_bytes,
    maxUploads: row.max_uploads,
    remainingUploads: Math.max(0, row.max_uploads - row.upload_count),
    forwardDepth: row.forward_depth,
    maxForwardDepth: row.max_forward_depth,
    delegationChain: parseDelegationChain(row.delegation_chain),
    responses,
    uploads,
  };
}

export async function respondExternalRequest(
  db: Kysely<Tables>,
  stash: StashFiles | null,
  limiter: RateLimiter,
  hookHosts: HookHosts,
  log: Logger,
  ip: string,
  token: string,
  passcodeHeader: string | undefined,
  input: ExternalRequestRespond,
): Promise<ExternalRequestRespondResult> {
  if (!REQUEST_TOKEN_RE.test(token))
    throw notFound("No request matches that link.");

  const tokenHash = sha256Buffer(token);
  const existing = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "root_request_id",
      "status",
      "expires_at",
      "revoked_at",
      "passcode_hash",
      "passcode_failures",
      "passcode_locked_until",
      "allowed_actions",
      "max_upload_bytes",
    ])
    .where("token_sha256", "=", tokenHash)
    .executeTakeFirst();
  if (!existing) throw notFound("No request matches that link.");
  assertTokenUsable(existing);

  const suppliedPasscode = input.passcode ?? passcodeHeader;
  const gate = await checkPasscodeGate(
    db,
    limiter,
    ip,
    existing,
    suppliedPasscode,
  );
  if (gate === "locked") {
    throw forbidden("A passcode is required to respond to this request.");
  }

  if (!existing.allowed_actions.includes(input.action)) {
    throw forbidden(`Action "${input.action}" is not allowed on this link.`);
  }

  let preparedUpload: {
    id: string;
    filename: string;
    contentType: string;
    size: number;
    sha256: string;
    storedAs: string | null;
  } | null = null;

  if (input.action === "upload") {
    if (!input.upload) {
      throw badRequest("upload metadata is required when action is upload.");
    }
    const filename = sanitizeFilename(input.upload.filename);
    const contentType = input.upload.contentType.trim().slice(0, 120);
    if (!contentType) throw badRequest("upload.contentType must not be empty.");

    if (input.upload.contentBase64 !== undefined) {
      const bytes = decodeUploadBase64(
        input.upload.contentBase64,
        existing.max_upload_bytes,
      );
      const computedSha = sha256Hex(bytes);
      if (
        input.upload.size !== undefined &&
        input.upload.size !== bytes.length
      ) {
        throw badRequest("upload.size does not match decoded contentBase64.");
      }
      if (
        input.upload.sha256 !== undefined &&
        input.upload.sha256 !== computedSha
      ) {
        throw badRequest("upload.sha256 does not match decoded contentBase64.");
      }
      let storedAs: string | null = null;
      if (stash?.hasKey) {
        const blobId = newId();
        await stash.write(
          blobId,
          (async function* () {
            yield bytes;
          })(),
          existing.max_upload_bytes,
        );
        storedAs = blobId;
      }
      preparedUpload = {
        id: newId(),
        filename,
        contentType,
        size: bytes.length,
        sha256: computedSha,
        storedAs,
      };
    } else {
      if (
        input.upload.size === undefined ||
        input.upload.sha256 === undefined
      ) {
        throw badRequest(
          "upload must include either contentBase64 or both size and sha256.",
        );
      }
      if (input.upload.size > existing.max_upload_bytes) {
        throw new ApiFailure(
          413,
          "payload_too_large",
          `Uploaded files are limited to ${existing.max_upload_bytes} bytes.`,
        );
      }
      preparedUpload = {
        id: newId(),
        filename,
        contentType,
        size: input.upload.size,
        sha256: input.upload.sha256,
        storedAs: null,
      };
    }
  } else if (input.upload !== undefined) {
    throw badRequest("upload is only accepted when action is upload.");
  }

  const actorName = sanitizeOptionalText(input.actorName, 120);
  const comment = sanitizeOptionalText(input.comment, 8192);
  const responseId = newId();
  const now = new Date();
  let committedBlob = false;

  try {
    const result = await db.transaction().execute(async (trx) => {
      await lockRequestChain(trx, existing.root_request_id);
      const row = await trx
        .selectFrom("external_requests")
        .selectAll()
        .where("id", "=", existing.id)
        .forUpdate()
        .executeTakeFirst();
      if (!row) throw notFound("No request matches that link.");
      assertTokenUsable(row);

      if (
        row.response_policy === "single_use" &&
        (row.status === "approved" || row.status === "changes_requested")
      ) {
        throw conflict("This single-use request has already been answered.");
      }

      if (input.action === "upload" && row.upload_count >= row.max_uploads) {
        throw conflict(
          `This request accepts at most ${row.max_uploads} uploaded files.`,
        );
      }

      const nextStatus: ExternalRequestStatus =
        input.action === "approve"
          ? "approved"
          : input.action === "request_changes"
            ? "changes_requested"
            : row.status;

      await trx
        .insertInto("external_request_responses")
        .values({
          id: responseId,
          request_id: row.id,
          root_request_id: row.root_request_id,
          action: input.action,
          actor_name: actorName,
          comment,
          metadata: JSON.stringify(
            preparedUpload
              ? {
                  uploadId: preparedUpload.id,
                  filename: preparedUpload.filename,
                  contentType: preparedUpload.contentType,
                  size: preparedUpload.size,
                  sha256: preparedUpload.sha256,
                }
              : {},
          ),
        })
        .execute();

      let uploadInfo: ExternalRequestUploadInfo | undefined;
      if (preparedUpload) {
        await trx
          .insertInto("external_request_uploads")
          .values({
            id: preparedUpload.id,
            request_id: row.id,
            root_request_id: row.root_request_id,
            response_id: responseId,
            filename: preparedUpload.filename,
            content_type: preparedUpload.contentType,
            size: preparedUpload.size,
            sha256: preparedUpload.sha256,
            stored_as: preparedUpload.storedAs,
          })
          .execute();
        uploadInfo = {
          id: preparedUpload.id,
          filename: preparedUpload.filename,
          contentType: preparedUpload.contentType,
          size: preparedUpload.size,
          sha256: preparedUpload.sha256,
          uploadedAt: now.toISOString(),
        };
      }

      await trx
        .updateTable("external_requests")
        .set({
          status: nextStatus,
          upload_count:
            input.action === "upload"
              ? sql<number>`upload_count + 1`
              : row.upload_count,
          responded_at: now,
          updated_at: now,
        })
        .where("id", "=", row.id)
        .execute();

      return {
        row,
        nextStatus,
        uploadInfo,
      };
    });

    if (preparedUpload?.storedAs && stash) {
      await stash.commit(preparedUpload.storedAs);
      committedBlob = true;
    }

    await dispatchRequestCallback(
      db,
      hookHosts,
      log,
      result.row.hook_id,
      "external_request.responded",
      {
        event: "external_request.responded",
        requestId: result.row.id,
        rootRequestId: result.row.root_request_id,
        responseId,
        action: input.action,
        status: result.nextStatus,
        title: result.row.title,
        recipientLabel: result.row.recipient_label,
        actorName,
        comment,
        upload: result.uploadInfo ?? null,
        delegationChain: parseDelegationChain(result.row.delegation_chain),
        respondedAt: now.toISOString(),
      },
    );

    return {
      requestId: result.row.id,
      responseId,
      status: result.nextStatus,
      action: input.action,
      respondedAt: now.toISOString(),
      ...(result.uploadInfo ? { upload: result.uploadInfo } : {}),
    };
  } catch (error) {
    if (!committedBlob && preparedUpload?.storedAs && stash) {
      await stash.discard(preparedUpload.storedAs);
    }
    throw error;
  }
}

export async function forwardExternalRequest(
  db: Kysely<Tables>,
  appOrigin: string,
  limiter: RateLimiter,
  hookHosts: HookHosts,
  log: Logger,
  ip: string,
  token: string,
  passcodeHeader: string | undefined,
  input: ExternalRequestForward,
): Promise<ExternalRequestForwardResult> {
  if (!REQUEST_TOKEN_RE.test(token))
    throw notFound("No request matches that link.");

  const recipientLabel = input.recipientLabel.trim();
  if (!recipientLabel) throw badRequest("recipientLabel must not be empty.");

  const tokenHash = sha256Buffer(token);
  const existing = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "root_request_id",
      "status",
      "expires_at",
      "revoked_at",
      "passcode_hash",
      "passcode_failures",
      "passcode_locked_until",
      "allowed_actions",
    ])
    .where("token_sha256", "=", tokenHash)
    .executeTakeFirst();
  if (!existing) throw notFound("No request matches that link.");
  assertTokenUsable(existing);

  const suppliedPasscode = input.passcode ?? passcodeHeader;
  const gate = await checkPasscodeGate(
    db,
    limiter,
    ip,
    existing,
    suppliedPasscode,
  );
  if (gate === "locked") {
    throw forbidden("A passcode is required to forward this request.");
  }
  if (!existing.allowed_actions.includes("forward")) {
    throw forbidden("Forwarding is not allowed on this link.");
  }

  const actorName = sanitizeOptionalText(input.actorName, 120);
  const note = sanitizeOptionalText(input.note, 2000);
  const childId = newId();
  const childToken = newToken();
  const childTokenHash = sha256Buffer(childToken);
  const childPasscodeHash =
    input.newPasscode !== undefined
      ? await hashPasscode(input.newPasscode)
      : existing.passcode_hash;
  const responseId = newId();
  const now = new Date();

  const forwarded = await db.transaction().execute(async (trx) => {
    await lockRequestChain(trx, existing.root_request_id);
    const parent = await trx
      .selectFrom("external_requests")
      .selectAll()
      .where("id", "=", existing.id)
      .forUpdate()
      .executeTakeFirst();
    if (!parent) throw notFound("No request matches that link.");
    assertTokenUsable(parent);

    if (
      parent.response_policy === "single_use" &&
      (parent.status === "approved" || parent.status === "changes_requested")
    ) {
      throw conflict("This single-use request has already been answered.");
    }
    if (parent.forward_depth >= parent.max_forward_depth) {
      throw conflict(
        `This request cannot be forwarded further (limit is ${parent.max_forward_depth} hops).`,
      );
    }

    const fromLabel = actorName ?? parent.recipient_label ?? undefined;
    const hop: ExternalRequestDelegationHop = {
      requestId: parent.id,
      ...(fromLabel ? { fromLabel } : {}),
      toLabel: recipientLabel.slice(0, 120),
      ...(note ? { note } : {}),
      forwardedAt: now.toISOString(),
    };
    const nextChain = [...parseDelegationChain(parent.delegation_chain), hop];

    await trx
      .insertInto("external_requests")
      .values({
        id: childId,
        token_sha256: childTokenHash,
        user_id: parent.user_id,
        host_key: parent.host_key,
        scope_id: parent.scope_id,
        hook_id: parent.hook_id,
        page_id: parent.page_id,
        title: parent.title,
        summary: parent.summary,
        question: parent.question,
        payload_sealed: parent.payload_sealed,
        sender_label: parent.sender_label,
        recipient_label: recipientLabel.slice(0, 120),
        allowed_actions: parent.allowed_actions,
        response_policy: parent.response_policy,
        passcode_hash: childPasscodeHash,
        max_upload_bytes: parent.max_upload_bytes,
        max_uploads: parent.max_uploads,
        upload_count: parent.upload_count,
        max_forward_depth: parent.max_forward_depth,
        forward_depth: parent.forward_depth + 1,
        root_request_id: parent.root_request_id,
        parent_request_id: parent.id,
        delegation_chain: JSON.stringify(nextChain),
        status: "pending",
        expires_at: parent.expires_at,
      })
      .execute();

    await trx
      .updateTable("external_requests")
      .set({
        status: "forwarded",
        revoked_at: now,
        forwarded_to_request_id: childId,
        forwarded_to_label: recipientLabel.slice(0, 120),
        forwarded_note: note,
        updated_at: now,
      })
      .where("id", "=", parent.id)
      .execute();

    await trx
      .insertInto("external_request_responses")
      .values({
        id: responseId,
        request_id: parent.id,
        root_request_id: parent.root_request_id,
        action: "forward",
        actor_name: actorName,
        comment: note,
        metadata: JSON.stringify({
          childRequestId: childId,
          forwardedToLabel: recipientLabel.slice(0, 120),
          forwardDepth: parent.forward_depth + 1,
        }),
      })
      .execute();

    return {
      parent,
      nextChain,
      forwardDepth: parent.forward_depth + 1,
    };
  });

  await dispatchRequestCallback(
    db,
    hookHosts,
    log,
    forwarded.parent.hook_id,
    "external_request.forwarded",
    {
      event: "external_request.forwarded",
      requestId: forwarded.parent.id,
      rootRequestId: forwarded.parent.root_request_id,
      childRequestId: childId,
      responseId,
      action: "forward",
      status: "forwarded",
      title: forwarded.parent.title,
      actorName,
      fromLabel: actorName ?? forwarded.parent.recipient_label,
      forwardedToLabel: recipientLabel.slice(0, 120),
      note,
      forwardDepth: forwarded.forwardDepth,
      maxForwardDepth: forwarded.parent.max_forward_depth,
      delegationChain: forwarded.nextChain,
      forwardedAt: now.toISOString(),
    },
  );

  return {
    parentRequestId: forwarded.parent.id,
    childRequestId: childId,
    token: childToken,
    url: `${appOrigin}/r/${childToken}`,
    expiresAt: forwarded.parent.expires_at.toISOString(),
    forwardDepth: forwarded.forwardDepth,
    maxForwardDepth: forwarded.parent.max_forward_depth,
    delegationChain: forwarded.nextChain,
  };
}

export async function revokeExternalRequest(
  db: Kysely<Tables>,
  userId: string,
  idOrToken: string,
  input: ExternalRequestRevoke | undefined,
): Promise<ExternalRequestRevokeResult> {
  const cascade = input?.cascade ?? true;
  const now = new Date();

  const byId = REQUEST_ID_RE.test(idOrToken);
  const byToken = REQUEST_TOKEN_RE.test(idOrToken);
  if (!byId && !byToken) throw notFound("No request matches that id or token.");

  return db.transaction().execute(async (trx) => {
    const target = await trx
      .selectFrom("external_requests")
      .select([
        "id",
        "root_request_id",
        "user_id",
        "scope_id",
        "status",
        "revoked_at",
      ])
      .where((eb) =>
        byId && byToken
          ? eb.or([
              eb("id", "=", idOrToken),
              eb("token_sha256", "=", sha256Buffer(idOrToken)),
            ])
          : byId
            ? eb("id", "=", idOrToken)
            : eb("token_sha256", "=", sha256Buffer(idOrToken)),
      )
      .executeTakeFirst();

    if (!target) throw notFound("No request matches that id or token.");
    const allowed =
      target.user_id === userId ||
      (target.scope_id !== null &&
        (await isAuthorizedScope(trx, target.scope_id, userId)));
    if (!allowed) throw notFound("No request matches that id or token.");

    await lockRequestChain(trx, target.root_request_id);

    if (cascade) {
      const updated = await trx
        .updateTable("external_requests")
        .set({
          status: "revoked",
          revoked_at: sql<Date>`coalesce(revoked_at, ${now})`,
          updated_at: now,
        })
        .where("root_request_id", "=", target.root_request_id)
        .where("status", "in", ["pending", "approved", "changes_requested"])
        .where("revoked_at", "is", null)
        .returning("id")
        .execute();
      return {
        id: target.id,
        status: "revoked" as const,
        revokedCount: updated.length,
        revokedAt: (target.revoked_at ?? now).toISOString(),
      };
    }

    const updated = await trx
      .updateTable("external_requests")
      .set({
        status: "revoked",
        revoked_at: sql<Date>`coalesce(revoked_at, ${now})`,
        updated_at: now,
      })
      .where("id", "=", target.id)
      .where("revoked_at", "is", null)
      .returning("id")
      .execute();

    return {
      id: target.id,
      status: "revoked" as const,
      revokedCount: updated.length,
      revokedAt: (target.revoked_at ?? now).toISOString(),
    };
  });
}

export async function getExternalRequestState(
  db: Kysely<Tables>,
  userId: string,
  id: string,
): Promise<ExternalRequestState> {
  if (!REQUEST_ID_RE.test(id)) throw notFound("No request has that id.");
  const row = await db
    .selectFrom("external_requests")
    .selectAll()
    .where("id", "=", id)
    .executeTakeFirst();
  if (!row) throw notFound("No request has that id.");
  const allowed =
    row.user_id === userId ||
    (row.scope_id !== null &&
      (await isAuthorizedScope(db, row.scope_id, userId)));
  if (!allowed) throw notFound("No request has that id.");

  const { responses, uploads } = await loadResponsesAndUploads(db, row.id);
  return {
    id: row.id,
    rootRequestId: row.root_request_id,
    ...(row.parent_request_id
      ? { parentRequestId: row.parent_request_id }
      : {}),
    ...(row.forwarded_to_request_id
      ? { forwardedToRequestId: row.forwarded_to_request_id }
      : {}),
    status: effectiveStatus(row),
    title: row.title,
    ...(row.sender_label ? { senderLabel: row.sender_label } : {}),
    ...(row.recipient_label ? { recipientLabel: row.recipient_label } : {}),
    responsePolicy: row.response_policy,
    allowedActions: row.allowed_actions,
    passcodeRequired: row.passcode_hash !== null,
    views: row.views,
    uploadCount: row.upload_count,
    maxUploadBytes: row.max_upload_bytes,
    maxUploads: row.max_uploads,
    forwardDepth: row.forward_depth,
    maxForwardDepth: row.max_forward_depth,
    ...(row.page_id ? { pageId: row.page_id } : {}),
    ...(row.hook_id ? { hookId: row.hook_id } : {}),
    delegationChain: parseDelegationChain(row.delegation_chain),
    responses,
    uploads,
    expiresAt: row.expires_at.toISOString(),
    ...(row.responded_at
      ? { respondedAt: row.responded_at.toISOString() }
      : {}),
    ...(row.revoked_at ? { revokedAt: row.revoked_at.toISOString() } : {}),
    createdAt: row.created_at.toISOString(),
  };
}

export async function findExternalRequestUpload(
  db: Kysely<Tables>,
  userId: string,
  requestId: string,
  uploadId: string,
): Promise<{
  filename: string;
  contentType: string;
  size: number;
  sha256: string;
  storedAs: string;
}> {
  if (!REQUEST_ID_RE.test(requestId) || !REQUEST_ID_RE.test(uploadId)) {
    throw notFound("No upload matches that id.");
  }
  const reqRow = await db
    .selectFrom("external_requests")
    .select(["id", "root_request_id", "user_id", "scope_id"])
    .where("id", "=", requestId)
    .executeTakeFirst();
  if (!reqRow) throw notFound("No upload matches that id.");
  const allowed =
    reqRow.user_id === userId ||
    (reqRow.scope_id !== null &&
      (await isAuthorizedScope(db, reqRow.scope_id, userId)));
  if (!allowed) throw notFound("No upload matches that id.");

  const upload = await db
    .selectFrom("external_request_uploads")
    .select(["filename", "content_type", "size", "sha256", "stored_as"])
    .where("id", "=", uploadId)
    .where("root_request_id", "=", reqRow.root_request_id)
    .executeTakeFirst();
  if (!upload?.stored_as)
    throw notFound("That upload has no stored file bytes.");
  return {
    filename: upload.filename,
    contentType: upload.content_type,
    size: upload.size,
    sha256: upload.sha256,
    storedAs: upload.stored_as,
  };
}

/**
 * Revokes all active external requests owned by `userId` on account deletion and returns
 * stored upload blob ids to remove after commit.
 */
export async function endAccountExternalRequests(
  trx: Transaction<Tables>,
  userId: string,
): Promise<string[]> {
  await trx
    .updateTable("external_requests")
    .set({
      status: "revoked",
      revoked_at: sql<Date>`coalesce(revoked_at, now())`,
      updated_at: new Date(),
    })
    .where("user_id", "=", userId)
    .where("revoked_at", "is", null)
    .execute();

  const uploads = await trx
    .updateTable("external_request_uploads")
    .set({ stored_as: null })
    .where(
      "request_id",
      "in",
      trx
        .selectFrom("external_requests")
        .select("id")
        .where("user_id", "=", userId),
    )
    .where("stored_as", "is not", null)
    .returning("stored_as")
    .execute();

  return uploads.flatMap((row) => (row.stored_as ? [row.stored_as] : []));
}

/**
 * Purges expired or revoked external requests older than 30 days and deletes their upload blobs.
 */
export async function purgeExternalRequests(
  db: Kysely<Tables>,
  target: string | StashTarget | null,
  log: Logger,
): Promise<void> {
  const cutoff = sql<Date>`now() - make_interval(days => ${KEPT_AFTER_DAYS})`;
  const storedUploads = await db
    .selectFrom("external_request_uploads")
    .innerJoin(
      "external_requests",
      "external_requests.id",
      "external_request_uploads.request_id",
    )
    .select("external_request_uploads.stored_as as stored")
    .where("external_request_uploads.stored_as", "is not", null)
    .where((eb) =>
      eb.or([
        eb("external_requests.expires_at", "<", cutoff),
        eb("external_requests.revoked_at", "<", cutoff),
      ]),
    )
    .execute();

  const gone = await db
    .deleteFrom("external_requests")
    .where((eb) =>
      eb.or([eb("expires_at", "<", cutoff), eb("revoked_at", "<", cutoff)]),
    )
    .executeTakeFirst();

  const blobs = storedUploads.flatMap((row) =>
    row.stored ? [row.stored] : [],
  );
  if (blobs.length && target) await removeStashFiles(target, blobs);
  if (gone.numDeletedRows > 0n) {
    log.info(
      { requests: Number(gone.numDeletedRows), uploads: blobs.length },
      "purged old external requests",
    );
  }
}
