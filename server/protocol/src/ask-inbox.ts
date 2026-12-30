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

/** Minimum decoded byte lengths for sikemux-crypto wrap envelopes. */
const X25519_V1_WRAP_MIN_BYTES = 32 + 12 + 16; // ephemeral pub + nonce + tag
const X25519_V2_WRAP_MIN_BYTES = 32 + 32 + 12 + 16; // sender + ephemeral + nonce + tag
const HYBRID_V3_VERSION_BYTE = 0x03;
const HYBRID_V3_WRAP_MIN_BYTES = 1 + 32 + 32 + 1088 + 12 + 16; // version + sender + ephemeral + ML-KEM-768 ct + nonce + tag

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

const BASE64URL_RE = /^[A-Za-z0-9_-]+$/;
const ASK_ID_RE = /^[A-Za-z0-9_.:-]{1,128}$/;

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
 * cross-ask, cross-host, or cross-version ciphertext substitution.
 */
export function buildAskInboxAad(params: {
  userId: string;
  askId: string;
  originHostId: DeviceKey;
  version: number;
}): string {
  return `sikemux-ask-inbox-v1|${params.userId}|${params.askId}|${params.originHostId}|${params.version}`;
}

/**
 * Canonical AAD binding for an encrypted answer payload sealed under the ask DEK.
 */
export function buildAskInboxAnswerAad(params: {
  userId: string;
  askId: string;
  originHostId: DeviceKey;
  version: number;
  answeredByDeviceId: DeviceKey | "session";
}): string {
  return `sikemux-ask-answer-v1|${params.userId}|${params.askId}|${params.originHostId}|${params.version}|${params.answeredByDeviceId}`;
}

function decodeBase64UrlLength(encoded: string): {
  byteLength: number;
  firstByte: number;
} | null {
  if (!encoded || !BASE64URL_RE.test(encoded)) return null;
  const remainder = encoded.length % 4;
  if (remainder === 1) return null;
  const byteLength = Math.floor((encoded.length * 3) / 4);
  const pad = remainder === 0 ? "" : "=".repeat(4 - remainder);
  const prefix = encoded.slice(0, 4);
  const normalized =
    prefix.replace(/-/g, "+").replace(/_/g, "/") +
    (prefix.length < 4 ? pad : "");
  const decoded = atob(normalized);
  if (decoded.length === 0) return null;
  return { byteLength, firstByte: decoded.charCodeAt(0) };
}

/**
 * Validates that a wrapped DEK slot conforms to the expected sikemux-crypto
 * base64url envelope framing for versions 1, 2, or 3 (X25519 + ML-KEM-768).
 */
export function isValidAskInboxEnvelopeFormat(
  wrappedDek: string,
  envelopeVersion: number,
): boolean {
  const parsed = decodeBase64UrlLength(wrappedDek);
  if (!parsed) return false;
  if (envelopeVersion === 1) {
    return parsed.byteLength >= X25519_V1_WRAP_MIN_BYTES;
  }
  if (envelopeVersion === 2) {
    return parsed.byteLength >= X25519_V2_WRAP_MIN_BYTES;
  }
  if (envelopeVersion === 3) {
    return (
      parsed.firstByte === HYBRID_V3_VERSION_BYTE &&
      parsed.byteLength >= HYBRID_V3_WRAP_MIN_BYTES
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
