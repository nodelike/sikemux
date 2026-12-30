import type {
  AccountEvent,
  AskInboxCloseReason,
  AskInboxConflictDetail,
  AskInboxConflictError,
  AskInboxCreateRequest,
  AskInboxId,
  AskInboxItem,
  AskInboxKeySlot,
  AskInboxKeySlotInput,
  AskInboxKeysUpsertRequest,
  AskInboxKeysUpsertResponse,
  AskInboxListResponse,
  AskInboxStatus,
  AskInboxTransitionRequest,
  DeviceKey,
} from "../generated/types.ts";
import {
  askInboxCloseReasonValues,
  askInboxStatusValues,
} from "../generated/types.ts";

export type {
  AskInboxCloseReason,
  AskInboxConflictDetail,
  AskInboxConflictError,
  AskInboxCreateRequest,
  AskInboxId,
  AskInboxItem,
  AskInboxKeySlot,
  AskInboxKeySlotInput,
  AskInboxKeysUpsertRequest,
  AskInboxKeysUpsertResponse,
  AskInboxListResponse,
  AskInboxStatus,
  AskInboxTransitionRequest,
};

export { askInboxCloseReasonValues, askInboxStatusValues };

export const ASK_INBOX_EVENT_TYPE = "ask_inbox.changed" as const;

export const ASK_INBOX_ENVELOPE_VERSIONS = [1, 2, 3] as const;
export type AskInboxEnvelopeVersion =
  (typeof ASK_INBOX_ENVELOPE_VERSIONS)[number];

export const ASK_INBOX_ACTIVE_STATUSES: readonly AskInboxStatus[] = [
  "open",
  "snoozed",
];

export const ASK_INBOX_TERMINAL_STATUSES: readonly AskInboxStatus[] = [
  "answered",
  "withdrawn",
  "expired",
];

/**
 * Store mobile builds that must continue working unmodified alongside the additive
 * /v1/ask-inbox HTTP endpoints and optional ask_inbox.changed live event.
 */
export const ASK_INBOX_STORE_COMPAT_VERSIONS = ["0.2.0", "0.2.4"] as const;

export const ASK_INBOX_AES_GCM_NONCE_BYTES = 12;
export const ASK_INBOX_AES_GCM_TAG_BYTES = 16;

/** Exact decoded byte lengths for sikemux-crypto 32-byte DEK wrap envelopes. */
export const ASK_INBOX_WRAP_V1_BYTES = 32 + 12 + 32 + 16; // ephemeral pub + nonce + wrapped DEK + tag = 92
export const ASK_INBOX_WRAP_V2_BYTES = 32 + 32 + 12 + 32 + 16; // sender + ephemeral + nonce + wrapped DEK + tag = 124
const HYBRID_V3_VERSION_BYTE = 0x03;
export const ASK_INBOX_WRAP_V3_BYTES = 1 + 32 + 32 + 1088 + 12 + 32 + 16; // version + sender + ephemeral + ML-KEM-768 ct + nonce + wrapped DEK + tag = 1213

/** Default hard TTL for a new ask when expiresAt is omitted (7 days). */
export const ASK_INBOX_DEFAULT_TTL_MS = 7 * 24 * 60 * 60 * 1000;
/** Maximum hard TTL allowed for any ask (30 days). */
export const ASK_INBOX_MAX_TTL_MS = 30 * 24 * 60 * 60 * 1000;
/** Default Tier 2 stale-host grace window (24 hours without heartbeat). */
export const ASK_INBOX_STALE_HOST_MS = 24 * 60 * 60 * 1000;
/** Default Tier 3 terminal retention window before Postgres purge (30 days). */
export const ASK_INBOX_RETENTION_MS = 30 * 24 * 60 * 60 * 1000;

export const ASK_INBOX_FORBIDDEN_PLAINTEXT_FIELDS = [
  "question",
  "prompt",
  "body",
  "choices",
  "options",
  "answer",
  "reply",
  "title",
  "summary",
  "text",
  "markdown",
  "plaintext",
] as const;

const BASE64URL_ALPHABET =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const BASE64URL_RE = /^[A-Za-z0-9_-]+$/;
const ASK_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

function assertCanonicalAadSegment(value: string, label: string): void {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code === 0x7c || code <= 0x1f || code === 0x7f) {
      throw new RangeError(
        `AAD ${label} cannot contain '|' or control characters.`,
      );
    }
  }
}

function assertPositiveSafeInteger(value: number, label: string): void {
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError(`AAD ${label} must be a positive integer.`);
  }
}

export function isAskInboxId(value: string): value is AskInboxId {
  return ASK_ID_RE.test(value);
}

export function isAskInboxStatus(value: string): value is AskInboxStatus {
  return (askInboxStatusValues as readonly string[]).includes(value);
}

export function isAskInboxCloseReason(
  value: string,
): value is AskInboxCloseReason {
  return (askInboxCloseReasonValues as readonly string[]).includes(value);
}

export function isAskInboxTerminal(status: AskInboxStatus): boolean {
  return (
    status === "answered" || status === "withdrawn" || status === "expired"
  );
}

export function isAskInboxActive(status: AskInboxStatus): boolean {
  return status === "open" || status === "snoozed";
}

/**
 * Canonical AAD binding for the ask body ciphertext. Prevents cross-user,
 * cross-org, cross-ask, cross-host, or cross-version ciphertext substitution.
 * Rejects '|' and control characters in every segment so the encoding is
 * injective; null/omitted orgId encodes as an empty segment.
 */
export function buildAskInboxAad(params: {
  userId: string;
  orgId?: string | null;
  askId: string;
  originHostId: DeviceKey;
  version: number;
}): string {
  const org = params.orgId ?? "";
  if (params.userId.length === 0) {
    throw new RangeError("AAD userId cannot be empty.");
  }
  assertCanonicalAadSegment(params.userId, "userId");
  assertCanonicalAadSegment(org, "orgId");
  assertCanonicalAadSegment(params.askId, "askId");
  assertCanonicalAadSegment(params.originHostId, "originHostId");
  assertPositiveSafeInteger(params.version, "version");
  return `sikemux-ask-inbox-v1|${params.userId}|${org}|${params.askId}|${params.originHostId}|${params.version}`;
}

/**
 * Canonical AAD binding for an encrypted answer payload sealed under the ask DEK.
 * Version must equal the post-transition ask version (expectedVersion + 1).
 */
export function buildAskInboxAnswerAad(params: {
  userId: string;
  orgId?: string | null;
  askId: string;
  originHostId: DeviceKey;
  version: number;
  answeredByDeviceId: DeviceKey | "session";
}): string {
  const org = params.orgId ?? "";
  if (params.userId.length === 0) {
    throw new RangeError("AAD userId cannot be empty.");
  }
  assertCanonicalAadSegment(params.userId, "userId");
  assertCanonicalAadSegment(org, "orgId");
  assertCanonicalAadSegment(params.askId, "askId");
  assertCanonicalAadSegment(params.originHostId, "originHostId");
  assertCanonicalAadSegment(params.answeredByDeviceId, "answeredByDeviceId");
  assertPositiveSafeInteger(params.version, "version");
  return `sikemux-ask-answer-v1|${params.userId}|${org}|${params.askId}|${params.originHostId}|${params.version}|${params.answeredByDeviceId}`;
}

/**
 * Verifies an AskInboxItem's body AAD against its metadata. Lifecycle transitions
 * that do not re-encrypt the body (such as snooze/unsnooze) bump `item.version`
 * without changing `item.aad`, so the embedded body version must fall in `1..item.version`.
 */
export function isValidAskInboxItemAad(
  item: Pick<
    AskInboxItem,
    "userId" | "orgId" | "askId" | "originHostId" | "version" | "aad"
  >,
): boolean {
  const parts = item.aad.split("|");
  if (parts.length !== 6) return false;
  const rawBodyVersion = parts[5];
  if (!rawBodyVersion || !/^[1-9][0-9]*$/.test(rawBodyVersion)) return false;
  const bodyVersion = Number(rawBodyVersion);
  if (!Number.isSafeInteger(bodyVersion) || bodyVersion > item.version) {
    return false;
  }
  try {
    return (
      item.aad ===
      buildAskInboxAad({
        userId: item.userId,
        orgId: item.orgId,
        askId: item.askId,
        originHostId: item.originHostId,
        version: bodyVersion,
      })
    );
  } catch {
    return false;
  }
}

/**
 * Verifies an answered AskInboxItem's answerAad against its authoritative metadata.
 */
export function isValidAskInboxAnswerAad(
  item: Pick<
    AskInboxItem,
    | "userId"
    | "orgId"
    | "askId"
    | "originHostId"
    | "version"
    | "answeredByDeviceId"
    | "answerAad"
  >,
): boolean {
  if (!item.answerAad) return false;
  try {
    return (
      item.answerAad ===
      buildAskInboxAnswerAad({
        userId: item.userId,
        orgId: item.orgId,
        askId: item.askId,
        originHostId: item.originHostId,
        version: item.version,
        answeredByDeviceId: item.answeredByDeviceId ?? "session",
      })
    );
  } catch {
    return false;
  }
}

function decodeCanonicalBase64UrlMeta(encoded: string): {
  byteLength: number;
  firstByte: number;
} | null {
  if (!encoded || !BASE64URL_RE.test(encoded)) return null;
  const remainder = encoded.length % 4;
  if (remainder === 1) return null;
  const lastVal = BASE64URL_ALPHABET.indexOf(encoded[encoded.length - 1] ?? "");
  if (lastVal < 0) return null;
  // Require canonical unpadded base64url with zeroed trailing unused bits.
  if (remainder === 2 && (lastVal & 0x0f) !== 0) return null;
  if (remainder === 3 && (lastVal & 0x03) !== 0) return null;

  const byteLength = Math.floor((encoded.length * 3) / 4);
  const c0 = BASE64URL_ALPHABET.indexOf(encoded[0] ?? "");
  const c1 = BASE64URL_ALPHABET.indexOf(encoded[1] ?? "");
  if (c0 < 0 || c1 < 0) return null;
  const firstByte = (c0 << 2) | (c1 >> 4);
  return { byteLength, firstByte };
}

/**
 * Validates that a wrapped 32-byte DEK slot conforms to the exact sikemux-crypto
 * canonical unpadded base64url envelope length for versions 1 (92 B), 2 (124 B),
 * or 3 (1213 B hybrid X25519 + ML-KEM-768 with leading 0x03 version byte).
 */
export function isValidAskInboxEnvelopeFormat(
  wrappedDek: string,
  envelopeVersion: number,
): boolean {
  const parsed = decodeCanonicalBase64UrlMeta(wrappedDek);
  if (!parsed) return false;
  if (envelopeVersion === 1) {
    return parsed.byteLength === ASK_INBOX_WRAP_V1_BYTES;
  }
  if (envelopeVersion === 2) {
    return parsed.byteLength === ASK_INBOX_WRAP_V2_BYTES;
  }
  if (envelopeVersion === 3) {
    return (
      parsed.firstByte === HYBRID_V3_VERSION_BYTE &&
      parsed.byteLength === ASK_INBOX_WRAP_V3_BYTES
    );
  }
  return false;
}

/**
 * Defense-in-depth guard confirming an object carries no forbidden plaintext ask fields.
 */
export function findForbiddenPlaintextFields(
  payload: Record<string, unknown>,
): string[] {
  const forbidden = new Set<string>(ASK_INBOX_FORBIDDEN_PLAINTEXT_FIELDS);
  return Object.keys(payload).filter((key) => forbidden.has(key.toLowerCase()));
}

/**
 * Live sync receipt emitted on /v1/live whenever an ask is created, updated,
 * snoozed, answered, withdrawn, expired, or receives new wrapped DEK slots.
 * Carries zero plaintext ask content.
 */
export interface AskInboxSyncReceipt {
  eventId: number;
  type: typeof ASK_INBOX_EVENT_TYPE;
  askId: AskInboxId;
  version: number;
  status: AskInboxStatus;
  at: string;
}

/**
 * Optional metadata stored alongside ask_inbox.changed account events so live
 * receipts converge immediately across all hosts, phones, and web sessions.
 */
export interface AskInboxEventMeta {
  askVersion: number;
  askStatus: AskInboxStatus;
  originHostId: DeviceKey;
  actorDeviceId: DeviceKey | null;
  closeReason: AskInboxCloseReason | null;
}

/**
 * Typed live sync receipt envelope for WebSocket consumers.
 */
export interface AskInboxLiveEnvelope {
  type: "events";
  events: readonly AccountEvent[];
}

/**
 * Extracts a strongly typed AskInboxSyncReceipt from an AccountEvent received
 * over /v1/live, or returns null for non-inbox or incomplete events.
 */
export function parseAskInboxSyncReceipt(
  event: AccountEvent,
): AskInboxSyncReceipt | null {
  if (event.type !== ASK_INBOX_EVENT_TYPE) return null;
  if (!event.askId || !isAskInboxId(event.askId)) return null;
  if (
    typeof event.askVersion !== "number" ||
    !Number.isSafeInteger(event.askVersion) ||
    event.askVersion < 1
  ) {
    return null;
  }
  if (!event.askStatus || !isAskInboxStatus(event.askStatus)) return null;
  return {
    eventId: event.id,
    type: ASK_INBOX_EVENT_TYPE,
    askId: event.askId,
    version: event.askVersion,
    status: event.askStatus,
    at: event.at,
  };
}
