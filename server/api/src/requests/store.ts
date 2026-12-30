import { createHash, randomBytes, scrypt, timingSafeEqual } from "node:crypto";
import type {
  ExternalRequestAction,
  ExternalRequestAgentStatus,
  ExternalRequestAgentStatusResult,
  ExternalRequestAgentStatusUpdate,
  ExternalRequestAuthorRole,
  ExternalRequestCreate,
  ExternalRequestCreated,
  ExternalRequestDelegationHop,
  ExternalRequestForward,
  ExternalRequestForwardResult,
  ExternalRequestPolicy,
  ExternalRequestRespond,
  ExternalRequestRespondResult,
  ExternalRequestResponseEntry,
  ExternalRequestRevoke,
  ExternalRequestRevokeResult,
  ExternalRequestSenderMessage,
  ExternalRequestSenderMessageResult,
  ExternalRequestState,
  ExternalRequestStatus,
  ExternalRequestUploadInfo,
  ExternalRequestUploadInput,
  ExternalRequestView,
  ExternalRequestViewer,
  LockoutReason,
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
/** Strict revision identifier so prose/PII cannot leak via pageRevision on E2EE threads. */
export const PAGE_REVISION_RE = /^[A-Za-z0-9._-]{1,32}$/;
/** Unpadded base64url AES-256-GCM ciphertext (12B IV + 16B tag = 28B = 38 chars minimum). */
const SEALED_RE = /^[A-Za-z0-9_-]{38,}$/;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;

export const DEFAULT_TTL_SECONDS = 7 * 24 * 60 * 60;
export const MAX_TTL_SECONDS = 90 * 24 * 60 * 60;
export const MIN_TTL_SECONDS = 60;
export const DEFAULT_MAX_UPLOAD_BYTES = 10 * 1024 * 1024;
export const HARD_MAX_UPLOAD_BYTES = 10 * 1024 * 1024;
export const AEAD_OVERHEAD_BYTES = 28;
export const DEFAULT_MAX_UPLOADS = 5;
export const MAX_ATOMIC_UPLOADS = 5;
export const MAX_SENDER_UPLOADS_PER_REQUEST = 50;
export const DEFAULT_MAX_FORWARD_DEPTH = 3;
export const MAX_LIVE_REQUESTS = 200;
export const MAX_PASSCODE_FAILURES = 5;
export const PASSCODE_LOCKOUT_SECONDS = 15 * 60;
const MAX_PREVIEW_SEALED_CHARS = 16384;
const MAX_OPENING_SEALED_CHARS = 131072;
const MAX_ENTRY_SEALED_CHARS = 65536;
const MAX_FORWARD_SEALED_CHARS = 32768;
const MAX_STATUS_SEALED_CHARS = 16384;
const MAX_UPLOAD_META_SEALED_CHARS = 8192;
const MAX_AGENT_STATUS_LABEL_CHARS = 200;
const PASSCODE_IP_LIMIT_PER_MIN = 20;
const PASSCODE_TOKEN_LIMIT_PER_MIN = 10;
const KEPT_AFTER_DAYS = 30;
const ENCRYPTED_UPLOAD_FILENAME = "encrypted.bin";
const ENCRYPTED_UPLOAD_CONTENT_TYPE = "application/octet-stream";

const ALL_ACTIONS: readonly ExternalRequestAction[] = [
  "approve",
  "request_changes",
  "upload",
  "forward",
  "reply",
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

function isUniqueViolation(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    (error as { code?: unknown }).code === "23505"
  );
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

function validateOptionalPageRevision(raw: string | undefined): string | null {
  if (raw === undefined) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!PAGE_REVISION_RE.test(trimmed)) {
    throw badRequest(
      "pageRevision must be 1-32 characters matching [A-Za-z0-9._-].",
    );
  }
  return trimmed;
}

function requireSealed(
  raw: string | undefined,
  field: string,
  maxLen: number,
): string {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed) throw badRequest(`${field} is required.`);
  if (trimmed.length > maxLen)
    throw badRequest(`${field} exceeds ${maxLen} characters.`);
  if (!SEALED_RE.test(trimmed)) {
    throw badRequest(
      `${field} must be valid unpadded base64url AES-GCM ciphertext.`,
    );
  }
  return trimmed;
}

function optionalSealed(
  raw: string | undefined,
  field: string,
  maxLen: number,
  strict: boolean,
): string | null {
  if (raw === undefined) return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.includes("#")) {
    throw badRequest(`${field} must not include a #key fragment.`);
  }
  if (strict) return requireSealed(trimmed, field, maxLen);
  return trimmed.slice(0, maxLen);
}

function validateOptionalId(raw: string | undefined, field: string): string {
  if (raw === undefined) return newId();
  if (!REQUEST_ID_RE.test(raw)) {
    throw badRequest(`${field} must be a 22-character base64url id.`);
  }
  return raw;
}

function requireExplicitId(raw: string | undefined, field: string): string {
  if (raw === undefined || !REQUEST_ID_RE.test(raw)) {
    throw badRequest(
      `${field} must be a 22-character base64url id when payloadSealed is set.`,
    );
  }
  return raw;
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
      "request_withdrawn",
      "This request link has been withdrawn.",
    );
  }
  if (status === "forwarded") {
    throw new ApiFailure(
      410,
      "request_forwarded",
      "This request link has been forwarded to another recipient.",
    );
  }
  if (status === "expired") {
    throw new ApiFailure(
      410,
      "request_expired",
      "This request link has expired.",
    );
  }
}

function lockoutFailure(
  lockedUntil: Date,
  reason: LockoutReason,
  message: string,
): ApiFailure {
  const retryAfterSeconds = Math.max(
    1,
    Math.ceil((lockedUntil.getTime() - Date.now()) / 1000),
  );
  return new ApiFailure(
    429,
    "rate_limited",
    message,
    {
      retryAfterSeconds,
      lockedUntil: lockedUntil.toISOString(),
      lockoutReason: reason,
    },
    retryAfterSeconds,
  );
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
    throw lockoutFailure(
      row.passcode_locked_until,
      "passcode_attempts",
      "Too many incorrect passcode attempts. Try again later.",
    );
  }
  if (
    !limiter.allow(`req-passcode-ip:${ip}`, PASSCODE_IP_LIMIT_PER_MIN) ||
    !limiter.allow(`req-passcode-id:${row.id}`, PASSCODE_TOKEN_LIMIT_PER_MIN)
  ) {
    throw lockoutFailure(
      new Date(Date.now() + 60_000),
      "rate_limit",
      "Too many passcode attempts. Try again in a minute.",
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
      let until = updated?.passcode_locked_until ?? null;
      if (!until) {
        const current = await db
          .selectFrom("external_requests")
          .select("passcode_locked_until")
          .where("id", "=", row.id)
          .executeTakeFirst();
        until = current?.passcode_locked_until ?? null;
      }
      throw lockoutFailure(
        until ?? new Date(Date.now() + PASSCODE_LOCKOUT_SECONDS * 1000),
        "passcode_attempts",
        "Too many incorrect passcode attempts. Try again later.",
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
    const current = await db
      .selectFrom("external_requests")
      .select("passcode_locked_until")
      .where("id", "=", row.id)
      .executeTakeFirst();
    throw lockoutFailure(
      current?.passcode_locked_until ??
        new Date(Date.now() + PASSCODE_LOCKOUT_SECONDS * 1000),
      "passcode_attempts",
      "Too many incorrect passcode attempts. Try again later.",
    );
  }
  return "unlocked";
}

function decodeUploadBase64(contentBase64: string, maxBytes: number): Buffer {
  const cleaned = contentBase64.replace(/\s+/g, "");
  if (!cleaned || !/^[A-Za-z0-9+/]+={0,2}$/.test(cleaned)) {
    throw badRequest("upload.contentBase64 must be valid base64.");
  }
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

interface PreparedUpload {
  id: string;
  authorRole: ExternalRequestAuthorRole;
  filename: string;
  contentType: string;
  size: number;
  sha256: string;
  encrypted: boolean;
  metaSealed: string | null;
  storedAs: string | null;
}

async function discardPreparedUploads(
  stash: StashFiles | null,
  uploads: readonly PreparedUpload[],
): Promise<void> {
  if (!stash) return;
  for (const upload of uploads) {
    if (upload.storedAs) {
      await stash.discard(upload.storedAs).catch(() => {});
    }
  }
}

async function prepareUploadInputs(
  inputs: readonly ExternalRequestUploadInput[],
  {
    e2ee,
    maxUploadBytes,
    stash,
    authorRole,
  }: {
    e2ee: boolean;
    maxUploadBytes: number;
    stash: StashFiles | null;
    authorRole: ExternalRequestAuthorRole;
  },
): Promise<PreparedUpload[]> {
  if (inputs.length === 0) return [];
  if (inputs.length > MAX_ATOMIC_UPLOADS) {
    throw badRequest(
      `At most ${MAX_ATOMIC_UPLOADS} files may be attached in one submission.`,
    );
  }

  const seenIds = new Set<string>();
  const prepared: PreparedUpload[] = [];

  try {
    for (const item of inputs) {
      const encrypted = item.encrypted === true;
      if (e2ee && !encrypted) {
        throw badRequest(
          "Uploads on an encrypted request must set encrypted=true.",
        );
      }

      const id = e2ee
        ? requireExplicitId(item.id, "upload.id")
        : validateOptionalId(item.id, "upload.id");
      if (seenIds.has(id)) {
        throw badRequest("Duplicate upload.id in the same submission.");
      }
      seenIds.add(id);

      let filename: string;
      let contentType: string;
      let metaSealed: string | null = null;
      const effectiveMaxBytes = encrypted
        ? maxUploadBytes + AEAD_OVERHEAD_BYTES
        : maxUploadBytes;

      if (encrypted) {
        if (
          e2ee &&
          item.filename !== undefined &&
          item.filename.trim() !== "" &&
          item.filename.trim() !== ENCRYPTED_UPLOAD_FILENAME
        ) {
          throw badRequest(
            `Plaintext upload.filename is not allowed on an encrypted request (omit or use "${ENCRYPTED_UPLOAD_FILENAME}").`,
          );
        }
        if (
          e2ee &&
          item.contentType !== undefined &&
          item.contentType.trim() !== "" &&
          item.contentType.trim() !== ENCRYPTED_UPLOAD_CONTENT_TYPE
        ) {
          throw badRequest(
            `Plaintext upload.contentType is not allowed on an encrypted request (omit or use "${ENCRYPTED_UPLOAD_CONTENT_TYPE}").`,
          );
        }
        metaSealed = e2ee
          ? requireSealed(
              item.metaSealed,
              "upload.metaSealed",
              MAX_UPLOAD_META_SEALED_CHARS,
            )
          : optionalSealed(
              item.metaSealed,
              "upload.metaSealed",
              MAX_UPLOAD_META_SEALED_CHARS,
              true,
            );
        filename = ENCRYPTED_UPLOAD_FILENAME;
        contentType = ENCRYPTED_UPLOAD_CONTENT_TYPE;
      } else {
        if (!item.filename) {
          throw badRequest("upload.filename is required.");
        }
        filename = sanitizeFilename(item.filename);
        contentType = (item.contentType ?? "").trim().slice(0, 120);
        if (!contentType) {
          throw badRequest("upload.contentType must not be empty.");
        }
      }

      if (item.contentBase64 !== undefined) {
        const bytes = decodeUploadBase64(item.contentBase64, effectiveMaxBytes);
        if (encrypted && bytes.length < AEAD_OVERHEAD_BYTES) {
          throw badRequest(
            "Encrypted upload payload is too short to contain an AES-GCM nonce and tag.",
          );
        }
        const computedSha = sha256Hex(bytes);
        if (item.size !== undefined && item.size !== bytes.length) {
          throw badRequest("upload.size does not match decoded contentBase64.");
        }
        if (item.sha256 !== undefined && item.sha256 !== computedSha) {
          throw badRequest(
            "upload.sha256 does not match decoded contentBase64.",
          );
        }
        let storedAs: string | null = null;
        if (stash?.hasKey) {
          const blobId = newId();
          await stash.write(
            blobId,
            (async function* () {
              yield bytes;
            })(),
            effectiveMaxBytes,
          );
          storedAs = blobId;
        }
        prepared.push({
          id,
          authorRole,
          filename,
          contentType,
          size: bytes.length,
          sha256: computedSha,
          encrypted,
          metaSealed,
          storedAs,
        });
      } else {
        if (item.size === undefined || item.sha256 === undefined) {
          throw badRequest(
            "upload must include either contentBase64 or both size and sha256.",
          );
        }
        if (!SHA256_HEX_RE.test(item.sha256)) {
          throw badRequest("upload.sha256 must be 64 lowercase hex chars.");
        }
        if (item.size > effectiveMaxBytes) {
          throw new ApiFailure(
            413,
            "payload_too_large",
            `Uploaded files are limited to ${effectiveMaxBytes} bytes.`,
          );
        }
        if (encrypted && item.size < AEAD_OVERHEAD_BYTES) {
          throw badRequest(
            "Encrypted upload size is too short to contain an AES-GCM nonce and tag.",
          );
        }
        prepared.push({
          id,
          authorRole,
          filename,
          contentType,
          size: item.size,
          sha256: item.sha256,
          encrypted,
          metaSealed,
          storedAs: null,
        });
      }
    }
    return prepared;
  } catch (error) {
    await discardPreparedUploads(stash, prepared);
    throw error;
  }
}

function toUploadInfo(
  upload: PreparedUpload,
  uploadedAt: Date,
): ExternalRequestUploadInfo {
  return {
    id: upload.id,
    authorRole: upload.authorRole,
    filename: upload.filename,
    contentType: upload.contentType,
    size: upload.size,
    sha256: upload.sha256,
    ...(upload.encrypted ? { encrypted: true } : {}),
    ...(upload.metaSealed ? { metaSealed: upload.metaSealed } : {}),
    uploadedAt: uploadedAt.toISOString(),
  };
}

function formatAgentStatus(row: {
  agent_status: "idle" | "working";
  agent_status_label: string | null;
  agent_status_sealed: string | null;
  agent_status_updated_at: Date | null;
}): ExternalRequestAgentStatus | undefined {
  if (
    row.agent_status_updated_at === null &&
    row.agent_status === "idle" &&
    row.agent_status_label === null &&
    row.agent_status_sealed === null
  ) {
    return undefined;
  }
  return {
    state: row.agent_status,
    ...(row.agent_status_label ? { label: row.agent_status_label } : {}),
    ...(row.agent_status_sealed
      ? { payloadSealed: row.agent_status_sealed }
      : {}),
    updatedAt: (row.agent_status_updated_at ?? new Date()).toISOString(),
  };
}

async function loadResponsesAndUploads(
  db: Kysely<Tables>,
  rootRequestId: string,
): Promise<{
  responses: ExternalRequestResponseEntry[];
  uploads: ExternalRequestUploadInfo[];
}> {
  const [responseRows, uploadRows] = await Promise.all([
    db
      .selectFrom("external_request_responses")
      .select([
        "id",
        "request_id",
        "action",
        "author_role",
        "is_agent",
        "actor_name",
        "comment",
        "payload_sealed",
        "page_id",
        "page_revision",
        "metadata",
        "created_at",
      ])
      .where("root_request_id", "=", rootRequestId)
      .orderBy("created_at", "asc")
      .orderBy("id", "asc")
      .execute(),
    db
      .selectFrom("external_request_uploads")
      .select([
        "id",
        "response_id",
        "author_role",
        "filename",
        "content_type",
        "size",
        "sha256",
        "encrypted",
        "meta_sealed",
        "created_at",
      ])
      .where("root_request_id", "=", rootRequestId)
      .orderBy("created_at", "asc")
      .orderBy("id", "asc")
      .execute(),
  ]);

  const uploadsByResponse = new Map<string, ExternalRequestUploadInfo[]>();
  const uploads: ExternalRequestUploadInfo[] = uploadRows.map((row) => {
    const info: ExternalRequestUploadInfo = {
      id: row.id,
      ...(row.response_id ? { responseId: row.response_id } : {}),
      authorRole: row.author_role,
      filename: row.filename,
      contentType: row.content_type,
      size: row.size,
      sha256: row.sha256,
      ...(row.encrypted ? { encrypted: true } : {}),
      ...(row.meta_sealed ? { metaSealed: row.meta_sealed } : {}),
      uploadedAt: row.created_at.toISOString(),
    };
    if (row.response_id) {
      const bucket = uploadsByResponse.get(row.response_id) ?? [];
      bucket.push(info);
      uploadsByResponse.set(row.response_id, bucket);
    }
    return info;
  });

  const responses: ExternalRequestResponseEntry[] = responseRows.map((row) => {
    const attached = uploadsByResponse.get(row.id) ?? [];
    const meta =
      row.metadata && typeof row.metadata === "object"
        ? (row.metadata as Record<string, unknown>)
        : {};
    const forwardedToLabel =
      typeof meta.forwardedToLabel === "string" &&
      meta.forwardedToLabel.length > 0
        ? meta.forwardedToLabel
        : undefined;
    return {
      id: row.id,
      requestId: row.request_id,
      action: row.action,
      authorRole: row.author_role,
      ...(row.is_agent ? { isAgent: true } : {}),
      ...(row.actor_name ? { actorName: row.actor_name } : {}),
      ...(row.comment ? { comment: row.comment } : {}),
      ...(row.payload_sealed ? { payloadSealed: row.payload_sealed } : {}),
      ...(attached[0] ? { upload: attached[0] } : {}),
      ...(attached.length > 0 ? { uploads: attached } : {}),
      ...(forwardedToLabel ? { forwardedToLabel } : {}),
      ...(row.page_id ? { pageId: row.page_id } : {}),
      ...(row.page_revision ? { pageRevision: row.page_revision } : {}),
      respondedAt: row.created_at.toISOString(),
    };
  });

  return { responses, uploads };
}

async function assertPublicOwnedPage(
  trx: Transaction<Tables>,
  userId: string,
  pageId: string,
): Promise<void> {
  const page = await trx
    .selectFrom("pages")
    .select(["user_id", "ended_at", "access_level"])
    .where("id", "=", pageId)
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
  stash: StashFiles | null,
  appOrigin: string,
  { userId, hostKey }: { userId: string; hostKey: string },
  input: ExternalRequestCreate,
): Promise<ExternalRequestCreated> {
  const e2ee = input.e2ee === true;
  let title: string;
  let summary: string | null;
  let question: string | null;
  let senderLabel: string | null;
  let recipientLabel: string | null;
  let previewSealed: string | null;
  let payloadSealed: string | null;

  if (e2ee) {
    if (
      (input.title !== undefined && input.title.trim().length > 0) ||
      (input.summary !== undefined && input.summary.trim().length > 0) ||
      (input.question !== undefined && input.question.trim().length > 0) ||
      (input.senderLabel !== undefined &&
        input.senderLabel.trim().length > 0) ||
      (input.recipientLabel !== undefined &&
        input.recipientLabel.trim().length > 0)
    ) {
      throw badRequest(
        "Plaintext fields (title, summary, question, senderLabel, recipientLabel) must not be set when e2ee is true.",
      );
    }
    title = "";
    summary = null;
    question = null;
    senderLabel = null;
    recipientLabel = null;
    payloadSealed = requireSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_OPENING_SEALED_CHARS,
    );
    previewSealed = optionalSealed(
      input.previewSealed,
      "previewSealed",
      MAX_PREVIEW_SEALED_CHARS,
      true,
    );
  } else {
    title = (input.title ?? "").trim();
    if (!title) throw badRequest("title must not be empty.");
    title = title.slice(0, 200);
    summary = sanitizeOptionalText(input.summary, 16384);
    question = sanitizeOptionalText(input.question, 4096);
    senderLabel = sanitizeOptionalText(input.senderLabel, 120);
    recipientLabel = sanitizeOptionalText(input.recipientLabel, 120);
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_OPENING_SEALED_CHARS,
      false,
    );
    previewSealed = optionalSealed(
      input.previewSealed,
      "previewSealed",
      MAX_PREVIEW_SEALED_CHARS,
      false,
    );
  }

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
  const pageRevision = validateOptionalPageRevision(input.pageRevision);

  if (input.scopeId !== undefined) {
    const allowed = await isAuthorizedScope(db, input.scopeId, userId);
    if (!allowed)
      throw forbidden("You are not an active member of this scope.");
  }

  const passcodeHash =
    input.passcode !== undefined ? await hashPasscode(input.passcode) : null;
  const id = e2ee
    ? requireExplicitId(input.id, "id")
    : validateOptionalId(input.id, "id");
  const rawToken = newToken();
  const tokenHash = sha256Buffer(rawToken);
  const now = new Date();
  const expiresAt = new Date(now.getTime() + ttlSeconds * 1000);

  const preparedUploads = await prepareUploadInputs(input.uploads ?? [], {
    e2ee,
    maxUploadBytes,
    stash,
    authorRole: "sender",
  });
  let committedBlobs = false;

  try {
    const row = await db.transaction().execute(async (trx) => {
      await holdStanding(trx, userId, { exclusive: true });
      await signInOf(trx, userId, hostKey);

      if (input.pageId !== undefined) {
        await assertPublicOwnedPage(trx, userId, input.pageId);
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
        .where("expires_at", ">", now)
        .executeTakeFirstOrThrow();
      if (Number(live) >= MAX_LIVE_REQUESTS) {
        throw conflict(
          `An account may have at most ${MAX_LIVE_REQUESTS} active external requests at once.`,
        );
      }

      const createdRow = await trx
        .insertInto("external_requests")
        .values({
          id,
          token_sha256: tokenHash,
          user_id: userId,
          host_key: hostKey,
          scope_id: input.scopeId ?? null,
          hook_id: input.hookId ?? null,
          page_id: input.pageId ?? null,
          page_revision: pageRevision,
          page_updated_at: input.pageId || pageRevision ? now : null,
          e2ee,
          title,
          summary,
          question,
          preview_sealed: previewSealed,
          payload_sealed: payloadSealed,
          sender_label: senderLabel,
          recipient_label: recipientLabel,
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
          "e2ee",
          "status",
          "title",
          "response_policy",
          "allowed_actions",
          "max_upload_bytes",
          "max_uploads",
          "max_forward_depth",
          "page_id",
          "page_revision",
          "hook_id",
          "expires_at",
          "created_at",
        ])
        .executeTakeFirstOrThrow();

      for (const upload of preparedUploads) {
        await trx
          .insertInto("external_request_uploads")
          .values({
            id: upload.id,
            request_id: id,
            root_request_id: id,
            response_id: null,
            author_role: "sender",
            filename: upload.filename,
            content_type: upload.contentType,
            size: upload.size,
            sha256: upload.sha256,
            encrypted: upload.encrypted,
            meta_sealed: upload.metaSealed,
            stored_as: upload.storedAs,
          })
          .execute();
      }

      return createdRow;
    });

    if (stash) {
      for (const upload of preparedUploads) {
        if (upload.storedAs) await stash.commit(upload.storedAs);
      }
      committedBlobs = true;
    }

    const uploadInfos = preparedUploads.map((upload) =>
      toUploadInfo(upload, row.created_at),
    );

    return {
      id: row.id,
      token: rawToken,
      url: `${appOrigin}/r/${rawToken}`,
      ...(row.e2ee ? { e2ee: true } : {}),
      status: row.status,
      title: row.title,
      responsePolicy: row.response_policy,
      allowedActions: row.allowed_actions,
      passcodeRequired: passcodeHash !== null,
      maxUploadBytes: row.max_upload_bytes,
      maxUploads: row.max_uploads,
      maxForwardDepth: row.max_forward_depth,
      ...(row.page_id ? { pageId: row.page_id } : {}),
      ...(row.page_revision ? { pageRevision: row.page_revision } : {}),
      ...(row.hook_id ? { hookId: row.hook_id } : {}),
      ...(uploadInfos.length > 0 ? { uploads: uploadInfos } : {}),
      expiresAt: row.expires_at.toISOString(),
      createdAt: row.created_at.toISOString(),
    };
  } catch (error) {
    if (!committedBlobs) await discardPreparedUploads(stash, preparedUploads);
    if (isUniqueViolation(error)) {
      throw conflict("A request or upload with that id already exists.");
    }
    throw error;
  }
}

export async function viewExternalRequest(
  db: Kysely<Tables>,
  limiter: RateLimiter,
  ip: string,
  token: string,
  passcode: string | undefined,
  viewer?: ExternalRequestViewer,
): Promise<ExternalRequestView> {
  if (!REQUEST_TOKEN_RE.test(token))
    throw notFound("No request matches that link.");

  const row = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "root_request_id",
      "parent_request_id",
      "e2ee",
      "status",
      "title",
      "summary",
      "question",
      "preview_sealed",
      "payload_sealed",
      "page_id",
      "page_revision",
      "page_updated_at",
      "agent_status",
      "agent_status_label",
      "agent_status_sealed",
      "agent_status_updated_at",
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
      "created_at",
    ])
    .where("token_sha256", "=", sha256Buffer(token))
    .executeTakeFirst();
  if (!row) throw notFound("No request matches that link.");
  assertTokenUsable(row);

  let rootCreatedAt = row.created_at;
  if (row.parent_request_id !== null) {
    const rootRow = await db
      .selectFrom("external_requests")
      .select("created_at")
      .where("id", "=", row.root_request_id)
      .executeTakeFirst();
    if (rootRow) rootCreatedAt = rootRow.created_at;
  }

  const gate = await checkPasscodeGate(db, limiter, ip, row, passcode);
  if (gate === "locked") {
    const nowMs = Date.now();
    const isLockedOut =
      row.passcode_locked_until !== null &&
      row.passcode_locked_until.getTime() > nowMs;
    return {
      id: row.id,
      rootRequestId: row.root_request_id,
      ...(row.e2ee ? { e2ee: true } : {}),
      locked: true,
      status: effectiveStatus(row),
      title: row.title,
      ...(row.sender_label ? { senderLabel: row.sender_label } : {}),
      ...(row.preview_sealed ? { previewSealed: row.preview_sealed } : {}),
      passcodeRequired: true,
      ...(isLockedOut && row.passcode_locked_until
        ? {
            lockedUntil: row.passcode_locked_until.toISOString(),
            retryAfterSeconds: Math.max(
              1,
              Math.ceil((row.passcode_locked_until.getTime() - nowMs) / 1000),
            ),
          }
        : {}),
      expiresAt: row.expires_at.toISOString(),
      createdAt: rootCreatedAt.toISOString(),
      ...(viewer ? { viewer } : {}),
    };
  }

  await db
    .updateTable("external_requests")
    .set({ views: sql<number>`views + 1` })
    .where("id", "=", row.id)
    .execute();

  const { responses, uploads } = await loadResponsesAndUploads(
    db,
    row.root_request_id,
  );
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
  const agentStatus = formatAgentStatus(row);

  return {
    id: row.id,
    rootRequestId: row.root_request_id,
    ...(row.e2ee ? { e2ee: true } : {}),
    locked: false,
    status,
    title: row.title,
    ...(row.sender_label ? { senderLabel: row.sender_label } : {}),
    ...(row.recipient_label ? { recipientLabel: row.recipient_label } : {}),
    passcodeRequired: row.passcode_hash !== null,
    expiresAt: row.expires_at.toISOString(),
    createdAt: rootCreatedAt.toISOString(),
    ...(row.preview_sealed ? { previewSealed: row.preview_sealed } : {}),
    ...(row.summary ? { summary: row.summary } : {}),
    ...(row.question ? { question: row.question } : {}),
    ...(row.payload_sealed ? { payloadSealed: row.payload_sealed } : {}),
    ...(row.page_id ? { pageId: row.page_id } : {}),
    ...(row.page_revision ? { pageRevision: row.page_revision } : {}),
    ...(row.page_updated_at
      ? { pageUpdatedAt: row.page_updated_at.toISOString() }
      : {}),
    ...(agentStatus ? { agentStatus } : {}),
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
    ...(viewer ? { viewer } : {}),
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
      "e2ee",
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

  if (input.upload !== undefined && input.uploads !== undefined) {
    throw badRequest("Specify either upload or uploads, not both.");
  }
  const rawUploads: ExternalRequestUploadInput[] =
    input.uploads !== undefined
      ? input.uploads
      : input.upload !== undefined
        ? [input.upload]
        : [];

  if (input.action === "upload" && rawUploads.length === 0) {
    throw badRequest("upload or uploads is required when action is upload.");
  }
  if (rawUploads.length > 0 && !existing.allowed_actions.includes("upload")) {
    throw forbidden('Action "upload" is not allowed on this link.');
  }

  let actorName: string | null;
  let comment: string | null;
  let payloadSealed: string | null;
  let responseId: string;

  if (existing.e2ee) {
    if (
      (input.actorName !== undefined && input.actorName.trim().length > 0) ||
      (input.comment !== undefined && input.comment.trim().length > 0)
    ) {
      throw badRequest(
        "Plaintext actorName and comment are not allowed on an encrypted request; seal them in payloadSealed.",
      );
    }
    actorName = null;
    comment = null;
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_ENTRY_SEALED_CHARS,
      true,
    );
    responseId = payloadSealed
      ? requireExplicitId(input.id, "id")
      : validateOptionalId(input.id, "id");
  } else {
    actorName = sanitizeOptionalText(input.actorName, 120);
    comment = sanitizeOptionalText(input.comment, 8192);
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_ENTRY_SEALED_CHARS,
      false,
    );
    responseId = validateOptionalId(input.id, "id");
  }

  if (
    input.action === "reply" &&
    !comment &&
    !payloadSealed &&
    rawUploads.length === 0
  ) {
    throw badRequest(
      "A reply must include comment, payloadSealed, or at least one file attachment.",
    );
  }

  const preparedUploads = await prepareUploadInputs(rawUploads, {
    e2ee: existing.e2ee,
    maxUploadBytes: existing.max_upload_bytes,
    stash,
    authorRole: "recipient",
  });

  const now = new Date();
  let committedBlobs = false;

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

      if (
        preparedUploads.length > 0 &&
        row.upload_count + preparedUploads.length > row.max_uploads
      ) {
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

      const entryMetadata =
        preparedUploads.length === 0
          ? {}
          : row.e2ee
            ? { uploadIds: preparedUploads.map((u) => u.id) }
            : preparedUploads.length === 1 && preparedUploads[0]
              ? {
                  uploadId: preparedUploads[0].id,
                  filename: preparedUploads[0].filename,
                  contentType: preparedUploads[0].contentType,
                  size: preparedUploads[0].size,
                  sha256: preparedUploads[0].sha256,
                }
              : { uploadIds: preparedUploads.map((u) => u.id) };

      await trx
        .insertInto("external_request_responses")
        .values({
          id: responseId,
          request_id: row.id,
          root_request_id: row.root_request_id,
          action: input.action,
          author_role: "recipient",
          is_agent: false,
          actor_name: actorName,
          comment,
          payload_sealed: payloadSealed,
          metadata: JSON.stringify(entryMetadata),
        })
        .execute();

      const uploadInfos: ExternalRequestUploadInfo[] = [];
      for (const upload of preparedUploads) {
        await trx
          .insertInto("external_request_uploads")
          .values({
            id: upload.id,
            request_id: row.id,
            root_request_id: row.root_request_id,
            response_id: responseId,
            author_role: "recipient",
            filename: upload.filename,
            content_type: upload.contentType,
            size: upload.size,
            sha256: upload.sha256,
            encrypted: upload.encrypted,
            meta_sealed: upload.metaSealed,
            stored_as: upload.storedAs,
          })
          .execute();
        uploadInfos.push({
          ...toUploadInfo(upload, now),
          responseId,
        });
      }

      await trx
        .updateTable("external_requests")
        .set({
          status: nextStatus,
          upload_count:
            preparedUploads.length > 0
              ? sql<number>`upload_count + ${preparedUploads.length}`
              : row.upload_count,
          responded_at: now,
          updated_at: now,
        })
        .where("id", "=", row.id)
        .execute();

      return {
        row,
        nextStatus,
        uploadInfos,
      };
    });

    if (stash) {
      for (const upload of preparedUploads) {
        if (upload.storedAs) await stash.commit(upload.storedAs);
      }
      committedBlobs = true;
    }

    const firstUpload = result.uploadInfos[0];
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
        authorRole: "recipient",
        status: result.nextStatus,
        e2ee: result.row.e2ee,
        title: result.row.title,
        recipientLabel: result.row.recipient_label,
        actorName,
        comment,
        payloadSealed,
        upload: firstUpload ?? null,
        uploads: result.uploadInfos,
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
      ...(firstUpload ? { upload: firstUpload } : {}),
      ...(result.uploadInfos.length > 0 ? { uploads: result.uploadInfos } : {}),
    };
  } catch (error) {
    if (!committedBlobs) await discardPreparedUploads(stash, preparedUploads);
    if (isUniqueViolation(error)) {
      throw conflict("A response or upload with that id already exists.");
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

  const tokenHash = sha256Buffer(token);
  const existing = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "root_request_id",
      "e2ee",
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

  let recipientLabel: string;
  let actorName: string | null;
  let note: string | null;
  let payloadSealed: string | null;
  let responseId: string;

  if (existing.e2ee) {
    if (
      (input.recipientLabel !== undefined &&
        input.recipientLabel.trim().length > 0) ||
      (input.actorName !== undefined && input.actorName.trim().length > 0) ||
      (input.note !== undefined && input.note.trim().length > 0)
    ) {
      throw badRequest(
        "Plaintext recipientLabel, actorName, and note are not allowed on an encrypted request; seal them in payloadSealed.",
      );
    }
    recipientLabel = "";
    actorName = null;
    note = null;
    payloadSealed = requireSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_FORWARD_SEALED_CHARS,
    );
    responseId = requireExplicitId(input.responseId, "responseId");
  } else {
    recipientLabel = (input.recipientLabel ?? "").trim().slice(0, 120);
    if (!recipientLabel) throw badRequest("recipientLabel must not be empty.");
    actorName = sanitizeOptionalText(input.actorName, 120);
    note = sanitizeOptionalText(input.note, 2000);
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_FORWARD_SEALED_CHARS,
      false,
    );
    responseId = validateOptionalId(input.responseId, "responseId");
  }

  const childId = newId();
  const childToken = newToken();
  const childTokenHash = sha256Buffer(childToken);
  const childPasscodeHash =
    input.newPasscode !== undefined
      ? await hashPasscode(input.newPasscode)
      : existing.passcode_hash;
  const now = new Date();

  let forwarded;
  try {
    forwarded = await db.transaction().execute(async (trx) => {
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

      const fromLabel = parent.e2ee
        ? undefined
        : (actorName ?? parent.recipient_label ?? undefined);
      const hop: ExternalRequestDelegationHop = {
        requestId: parent.id,
        responseId,
        ...(fromLabel ? { fromLabel } : {}),
        toLabel: recipientLabel,
        ...(note ? { note } : {}),
        ...(payloadSealed ? { payloadSealed } : {}),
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
          page_revision: parent.page_revision,
          page_updated_at: parent.page_updated_at,
          e2ee: parent.e2ee,
          title: parent.title,
          summary: parent.summary,
          question: parent.question,
          preview_sealed: parent.preview_sealed,
          payload_sealed: parent.payload_sealed,
          agent_status: parent.agent_status,
          agent_status_label: parent.agent_status_label,
          agent_status_sealed: parent.agent_status_sealed,
          agent_status_updated_at: parent.agent_status_updated_at,
          sender_label: parent.sender_label,
          recipient_label: parent.e2ee ? null : recipientLabel,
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
          forwarded_to_label: parent.e2ee ? null : recipientLabel,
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
          author_role: "recipient",
          is_agent: false,
          actor_name: actorName,
          comment: note,
          payload_sealed: payloadSealed,
          metadata: JSON.stringify({
            childRequestId: childId,
            ...(parent.e2ee ? {} : { forwardedToLabel: recipientLabel }),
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
  } catch (error) {
    if (isUniqueViolation(error)) {
      throw conflict("A response with that responseId already exists.");
    }
    throw error;
  }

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
      authorRole: "recipient",
      status: "forwarded",
      e2ee: forwarded.parent.e2ee,
      title: forwarded.parent.title,
      actorName,
      fromLabel: forwarded.parent.e2ee
        ? null
        : (actorName ?? forwarded.parent.recipient_label),
      forwardedToLabel: forwarded.parent.e2ee ? null : recipientLabel,
      note,
      payloadSealed,
      forwardDepth: forwarded.forwardDepth,
      maxForwardDepth: forwarded.parent.max_forward_depth,
      delegationChain: forwarded.nextChain,
      forwardedAt: now.toISOString(),
    },
  );

  return {
    parentRequestId: forwarded.parent.id,
    childRequestId: childId,
    responseId,
    token: childToken,
    url: `${appOrigin}/r/${childToken}`,
    expiresAt: forwarded.parent.expires_at.toISOString(),
    forwardDepth: forwarded.forwardDepth,
    maxForwardDepth: forwarded.parent.max_forward_depth,
    delegationChain: forwarded.nextChain,
  };
}

export async function postExternalRequestSenderMessage(
  db: Kysely<Tables>,
  stash: StashFiles | null,
  userId: string,
  id: string,
  input: ExternalRequestSenderMessage,
): Promise<ExternalRequestSenderMessageResult> {
  if (!REQUEST_ID_RE.test(id)) throw notFound("No request has that id.");

  const target = await db
    .selectFrom("external_requests")
    .select([
      "id",
      "root_request_id",
      "user_id",
      "scope_id",
      "e2ee",
      "max_upload_bytes",
    ])
    .where("id", "=", id)
    .executeTakeFirst();
  if (!target) throw notFound("No request has that id.");
  const allowed =
    target.user_id === userId ||
    (target.scope_id !== null &&
      (await isAuthorizedScope(db, target.scope_id, userId)));
  if (!allowed) throw notFound("No request has that id.");

  const kind = input.kind ?? "reply";
  const isAgent = input.isAgent === true;
  const pageRevision = validateOptionalPageRevision(input.pageRevision);

  let actorName: string | null;
  let comment: string | null;
  let payloadSealed: string | null;
  let entryId: string;
  let statusLabel: string | null = null;
  let statusSealed: string | null = null;

  if (target.e2ee) {
    if (
      (input.actorName !== undefined && input.actorName.trim().length > 0) ||
      (input.comment !== undefined && input.comment.trim().length > 0)
    ) {
      throw badRequest(
        "Plaintext actorName and comment are not allowed on an encrypted request; seal them in payloadSealed.",
      );
    }
    if (
      input.agentStatus?.label !== undefined &&
      input.agentStatus.label.trim().length > 0
    ) {
      throw badRequest(
        "Plaintext agentStatus.label is not allowed on an encrypted request; seal it in agentStatus.payloadSealed.",
      );
    }
    actorName = null;
    comment = null;
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_ENTRY_SEALED_CHARS,
      true,
    );
    entryId = payloadSealed
      ? requireExplicitId(input.id, "id")
      : validateOptionalId(input.id, "id");
    statusSealed = optionalSealed(
      input.agentStatus?.payloadSealed,
      "agentStatus.payloadSealed",
      MAX_STATUS_SEALED_CHARS,
      true,
    );
  } else {
    actorName = sanitizeOptionalText(input.actorName, 120);
    comment = sanitizeOptionalText(input.comment, 8192);
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_ENTRY_SEALED_CHARS,
      false,
    );
    entryId = validateOptionalId(input.id, "id");
    statusLabel = sanitizeOptionalText(
      input.agentStatus?.label,
      MAX_AGENT_STATUS_LABEL_CHARS,
    );
    statusSealed = optionalSealed(
      input.agentStatus?.payloadSealed,
      "agentStatus.payloadSealed",
      MAX_STATUS_SEALED_CHARS,
      false,
    );
  }

  const rawUploads = input.uploads ?? [];
  if (
    !comment &&
    !payloadSealed &&
    rawUploads.length === 0 &&
    !input.pageId &&
    !pageRevision
  ) {
    throw badRequest(
      "A sender message must include comment, payloadSealed, uploads, pageId, or pageRevision.",
    );
  }

  const preparedUploads = await prepareUploadInputs(rawUploads, {
    e2ee: target.e2ee,
    maxUploadBytes: target.max_upload_bytes,
    stash,
    authorRole: "sender",
  });

  const now = new Date();
  let committedBlobs = false;

  try {
    const result = await db.transaction().execute(async (trx) => {
      await lockRequestChain(trx, target.root_request_id);
      const chainRows = await trx
        .selectFrom("external_requests")
        .selectAll()
        .where("root_request_id", "=", target.root_request_id)
        .orderBy("forward_depth", "desc")
        .forUpdate()
        .execute();

      const head =
        chainRows.find((r) => r.status !== "forwarded") ?? chainRows[0];
      if (!head) throw notFound("No request has that id.");

      const headStatus = effectiveStatus(head);
      if (headStatus === "revoked") {
        throw new ApiFailure(
          410,
          "request_withdrawn",
          "This request link has been withdrawn.",
        );
      }
      if (headStatus === "expired") {
        throw new ApiFailure(
          410,
          "request_expired",
          "This request link has expired.",
        );
      }

      if (input.pageId !== undefined) {
        await assertPublicOwnedPage(trx, userId, input.pageId);
      }

      if (preparedUploads.length > 0) {
        const { count } = await trx
          .selectFrom("external_request_uploads")
          .select((eb) => eb.fn.countAll<string>().as("count"))
          .where("root_request_id", "=", target.root_request_id)
          .where("author_role", "=", "sender")
          .executeTakeFirstOrThrow();
        if (
          Number(count) + preparedUploads.length >
          MAX_SENDER_UPLOADS_PER_REQUEST
        ) {
          throw conflict(
            `This request accepts at most ${MAX_SENDER_UPLOADS_PER_REQUEST} sender-uploaded files.`,
          );
        }
      }

      const nextPageId = input.pageId ?? head.page_id;
      const nextPageRevision = pageRevision ?? head.page_revision;
      const pageTouched =
        input.pageId !== undefined ||
        pageRevision !== null ||
        kind === "revise";
      const nextStatus: ExternalRequestStatus =
        kind === "revise" && head.status === "changes_requested"
          ? "pending"
          : head.status;

      await trx
        .insertInto("external_request_responses")
        .values({
          id: entryId,
          request_id: head.id,
          root_request_id: target.root_request_id,
          action: kind,
          author_role: "sender",
          is_agent: isAgent,
          actor_name: actorName,
          comment,
          payload_sealed: payloadSealed,
          page_id: input.pageId ?? null,
          page_revision: pageRevision,
          metadata: JSON.stringify(
            preparedUploads.length > 0
              ? { uploadIds: preparedUploads.map((u) => u.id) }
              : {},
          ),
        })
        .execute();

      const uploadInfos: ExternalRequestUploadInfo[] = [];
      for (const upload of preparedUploads) {
        await trx
          .insertInto("external_request_uploads")
          .values({
            id: upload.id,
            request_id: head.id,
            root_request_id: target.root_request_id,
            response_id: entryId,
            author_role: "sender",
            filename: upload.filename,
            content_type: upload.contentType,
            size: upload.size,
            sha256: upload.sha256,
            encrypted: upload.encrypted,
            meta_sealed: upload.metaSealed,
            stored_as: upload.storedAs,
          })
          .execute();
        uploadInfos.push({
          ...toUploadInfo(upload, now),
          responseId: entryId,
        });
      }

      const updateValues: Partial<{
        status: ExternalRequestStatus;
        page_id: string | null;
        page_revision: string | null;
        page_updated_at: Date | null;
        agent_status: "idle" | "working";
        agent_status_label: string | null;
        agent_status_sealed: string | null;
        agent_status_updated_at: Date | null;
        updated_at: Date;
      }> = {
        status: nextStatus,
        updated_at: now,
      };
      if (pageTouched) {
        updateValues.page_id = nextPageId;
        updateValues.page_revision = nextPageRevision;
        updateValues.page_updated_at = now;
      }
      if (input.agentStatus) {
        updateValues.agent_status = input.agentStatus.state;
        updateValues.agent_status_label = statusLabel;
        updateValues.agent_status_sealed = statusSealed;
        updateValues.agent_status_updated_at = now;
      }

      await trx
        .updateTable("external_requests")
        .set(updateValues)
        .where("id", "=", head.id)
        .execute();

      const agentStatus: ExternalRequestAgentStatus | undefined =
        input.agentStatus
          ? {
              state: input.agentStatus.state,
              ...(statusLabel ? { label: statusLabel } : {}),
              ...(statusSealed ? { payloadSealed: statusSealed } : {}),
              updatedAt: now.toISOString(),
            }
          : formatAgentStatus(head);

      const entry: ExternalRequestResponseEntry = {
        id: entryId,
        requestId: head.id,
        action: kind,
        authorRole: "sender",
        ...(isAgent ? { isAgent: true } : {}),
        ...(actorName ? { actorName } : {}),
        ...(comment ? { comment } : {}),
        ...(payloadSealed ? { payloadSealed } : {}),
        ...(uploadInfos[0] ? { upload: uploadInfos[0] } : {}),
        ...(uploadInfos.length > 0 ? { uploads: uploadInfos } : {}),
        ...(input.pageId ? { pageId: input.pageId } : {}),
        ...(pageRevision ? { pageRevision } : {}),
        respondedAt: now.toISOString(),
      };

      return {
        requestId: head.id,
        rootRequestId: target.root_request_id,
        entry,
        ...(nextPageId ? { pageId: nextPageId } : {}),
        ...(nextPageRevision ? { pageRevision: nextPageRevision } : {}),
        ...(agentStatus ? { agentStatus } : {}),
      };
    });

    if (stash) {
      for (const upload of preparedUploads) {
        if (upload.storedAs) await stash.commit(upload.storedAs);
      }
      committedBlobs = true;
    }

    return result;
  } catch (error) {
    if (!committedBlobs) await discardPreparedUploads(stash, preparedUploads);
    if (isUniqueViolation(error)) {
      throw conflict("A message or upload with that id already exists.");
    }
    throw error;
  }
}

export async function updateExternalRequestStatus(
  db: Kysely<Tables>,
  userId: string,
  id: string,
  input: ExternalRequestAgentStatusUpdate,
): Promise<ExternalRequestAgentStatusResult> {
  if (!REQUEST_ID_RE.test(id)) throw notFound("No request has that id.");

  const target = await db
    .selectFrom("external_requests")
    .select(["id", "root_request_id", "user_id", "scope_id", "e2ee"])
    .where("id", "=", id)
    .executeTakeFirst();
  if (!target) throw notFound("No request has that id.");
  const allowed =
    target.user_id === userId ||
    (target.scope_id !== null &&
      (await isAuthorizedScope(db, target.scope_id, userId)));
  if (!allowed) throw notFound("No request has that id.");

  let label: string | null = null;
  let payloadSealed: string | null = null;
  if (target.e2ee) {
    if (input.label !== undefined && input.label.trim().length > 0) {
      throw badRequest(
        "Plaintext label is not allowed on an encrypted request; seal it in payloadSealed.",
      );
    }
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_STATUS_SEALED_CHARS,
      true,
    );
  } else {
    label = sanitizeOptionalText(input.label, MAX_AGENT_STATUS_LABEL_CHARS);
    payloadSealed = optionalSealed(
      input.payloadSealed,
      "payloadSealed",
      MAX_STATUS_SEALED_CHARS,
      false,
    );
  }
  const pageRevision = validateOptionalPageRevision(input.pageRevision);
  const now = new Date();

  return db.transaction().execute(async (trx) => {
    await lockRequestChain(trx, target.root_request_id);
    const chainRows = await trx
      .selectFrom("external_requests")
      .selectAll()
      .where("root_request_id", "=", target.root_request_id)
      .orderBy("forward_depth", "desc")
      .forUpdate()
      .execute();

    const head =
      chainRows.find((r) => r.status !== "forwarded") ?? chainRows[0];
    if (!head) throw notFound("No request has that id.");

    const headStatus = effectiveStatus(head);
    if (headStatus === "revoked") {
      throw new ApiFailure(
        410,
        "request_withdrawn",
        "This request link has been withdrawn.",
      );
    }
    if (headStatus === "expired") {
      throw new ApiFailure(
        410,
        "request_expired",
        "This request link has expired.",
      );
    }

    await trx
      .updateTable("external_requests")
      .set({
        agent_status: input.state,
        agent_status_label: label,
        agent_status_sealed: payloadSealed,
        agent_status_updated_at: now,
        ...(pageRevision !== null
          ? { page_revision: pageRevision, page_updated_at: now }
          : {}),
        updated_at: now,
      })
      .where("id", "=", head.id)
      .execute();

    const nextRevision = pageRevision ?? head.page_revision;
    const nextPageUpdatedAt =
      pageRevision !== null ? now : head.page_updated_at;

    return {
      requestId: head.id,
      rootRequestId: target.root_request_id,
      agentStatus: {
        state: input.state,
        ...(label ? { label } : {}),
        ...(payloadSealed ? { payloadSealed } : {}),
        updatedAt: now.toISOString(),
      },
      ...(nextRevision ? { pageRevision: nextRevision } : {}),
      ...(nextPageUpdatedAt
        ? { pageUpdatedAt: nextPageUpdatedAt.toISOString() }
        : {}),
    };
  });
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

  const chainRows = await db
    .selectFrom("external_requests")
    .selectAll()
    .where("root_request_id", "=", row.root_request_id)
    .orderBy("forward_depth", "desc")
    .execute();
  const head =
    chainRows.find((r) => r.status !== "forwarded") ?? chainRows[0] ?? row;
  const rootRow = chainRows.find((r) => r.id === row.root_request_id) ?? row;

  const { responses, uploads } = await loadResponsesAndUploads(
    db,
    head.root_request_id,
  );
  const agentStatus = formatAgentStatus(head);

  return {
    id: head.id,
    rootRequestId: head.root_request_id,
    ...(head.parent_request_id
      ? { parentRequestId: head.parent_request_id }
      : {}),
    ...(head.forwarded_to_request_id
      ? { forwardedToRequestId: head.forwarded_to_request_id }
      : {}),
    ...(head.e2ee ? { e2ee: true } : {}),
    status: effectiveStatus(head),
    title: head.title,
    ...(head.preview_sealed ? { previewSealed: head.preview_sealed } : {}),
    ...(head.payload_sealed ? { payloadSealed: head.payload_sealed } : {}),
    ...(head.sender_label ? { senderLabel: head.sender_label } : {}),
    ...(head.recipient_label ? { recipientLabel: head.recipient_label } : {}),
    responsePolicy: head.response_policy,
    allowedActions: head.allowed_actions,
    passcodeRequired: head.passcode_hash !== null,
    views: head.views,
    uploadCount: head.upload_count,
    maxUploadBytes: head.max_upload_bytes,
    maxUploads: head.max_uploads,
    forwardDepth: head.forward_depth,
    maxForwardDepth: head.max_forward_depth,
    ...(head.page_id ? { pageId: head.page_id } : {}),
    ...(head.page_revision ? { pageRevision: head.page_revision } : {}),
    ...(head.page_updated_at
      ? { pageUpdatedAt: head.page_updated_at.toISOString() }
      : {}),
    ...(agentStatus ? { agentStatus } : {}),
    ...(head.hook_id ? { hookId: head.hook_id } : {}),
    delegationChain: parseDelegationChain(head.delegation_chain),
    responses,
    uploads,
    expiresAt: head.expires_at.toISOString(),
    ...(head.responded_at
      ? { respondedAt: head.responded_at.toISOString() }
      : {}),
    ...(head.revoked_at ? { revokedAt: head.revoked_at.toISOString() } : {}),
    createdAt: rootRow.created_at.toISOString(),
  };
}

export interface StoredRequestUpload {
  filename: string;
  contentType: string;
  size: number;
  sha256: string;
  storedAs: string;
  encrypted: boolean;
  authorRole: ExternalRequestAuthorRole;
}

export async function findExternalRequestUpload(
  db: Kysely<Tables>,
  userId: string,
  requestId: string,
  uploadId: string,
): Promise<StoredRequestUpload> {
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
    .select([
      "filename",
      "content_type",
      "size",
      "sha256",
      "stored_as",
      "encrypted",
      "author_role",
    ])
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
    encrypted: upload.encrypted,
    authorRole: upload.author_role,
  };
}

export async function findExternalRequestThreadFile(
  db: Kysely<Tables>,
  limiter: RateLimiter,
  ip: string,
  token: string,
  passcode: string | undefined,
  uploadId: string,
): Promise<StoredRequestUpload> {
  if (!REQUEST_TOKEN_RE.test(token) || !REQUEST_ID_RE.test(uploadId)) {
    throw notFound("No file matches that link.");
  }
  const reqRow = await db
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
    ])
    .where("token_sha256", "=", sha256Buffer(token))
    .executeTakeFirst();
  if (!reqRow) throw notFound("No file matches that link.");
  assertTokenUsable(reqRow);

  const gate = await checkPasscodeGate(db, limiter, ip, reqRow, passcode);
  if (gate === "locked") {
    throw forbidden("A passcode is required to download files on this link.");
  }

  const upload = await db
    .selectFrom("external_request_uploads")
    .select([
      "filename",
      "content_type",
      "size",
      "sha256",
      "stored_as",
      "encrypted",
      "author_role",
    ])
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
    encrypted: upload.encrypted,
    authorRole: upload.author_role,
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
