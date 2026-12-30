import {
  createPrivateKey,
  createPublicKey,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";

import { hexToBytes } from "./cloud-state-crypto.ts";

export const ORG_POLICY_PAYLOAD_PREFIX = "sikemux-org-policy|v1|";
export const ORG_POLICY_CLOCK_SKEW_SECS = 60;
export const DEFAULT_ORG_POLICY_OFFLINE_GRACE_SECS = 24 * 60 * 60;
export const MAX_ORG_POLICY_OFFLINE_GRACE_SECS = 7 * 24 * 60 * 60;

const ED25519_PKCS8_PREFIX = Buffer.from(
  "302e020100300506032b657004220420",
  "hex",
);
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/**
 * Signed org autonomy policy envelope matching
 * `crates/sikemux-remote/src/server/account/orgs.rs::CanonicalPolicyEnvelope` 1:1.
 * The 6 extended fields (`a2a*` + `insightSharingLevel`) are omitted from the
 * canonical JSON when `undefined` so 14-key pre-A2A and 20-key full envelopes
 * both match Rust's `#[serde(skip_serializing_if = "Option::is_none")]`.
 */
export interface OrgPolicyRecord {
  readonly orgId: string;
  readonly yoloMode: string | null;
  readonly enforceFailClosed: boolean;
  readonly maxAutonomousShellRisk: string | null;
  readonly allowedCliProviders: readonly string[] | null;
  readonly autoModePolicy: string | null;
  readonly egressMode: string | null;
  readonly allowedEgressDomains: readonly string[];
  readonly insightSharingLevel?: string;
  readonly policyVersion: number | null;
  readonly updatedAt: string | null;
  readonly issuedAt: number | null;
  readonly expiresAt: number | null;
  readonly offlineGraceSecs: number | null;
  readonly keyId: string | null;
  readonly a2aEnabled?: boolean;
  readonly a2aMaxTrust?: string;
  readonly a2aMaxWakesPerHour?: number;
  readonly a2aMaxHops?: number;
  readonly a2aMaxTurns?: number;
  readonly signature?: string | null;
}

export interface OrgPolicyVerifyOptions {
  readonly reachable: boolean;
  readonly nowSecs: number;
  readonly requireSigned: boolean;
  readonly syncedAtSecs?: number;
  readonly minPolicyVersion?: number;
}

export type OrgPolicyVerification =
  | { readonly status: "valid" }
  | { readonly status: "unsigned_allowed" }
  | { readonly status: "tampered"; readonly reason: string }
  | { readonly status: "stale"; readonly reason: string };

/**
 * Exact canonical UTF-8 payload signed by EE and verified by
 * `crates/sikemux-remote/src/server/account/orgs.rs::canonical_policy_payload`.
 */
export function canonicalOrgPolicyPayload(record: OrgPolicyRecord): string {
  const entries: Record<string, unknown> = {
    ...(record.a2aEnabled !== undefined
      ? { a2aEnabled: record.a2aEnabled }
      : {}),
    ...(record.a2aMaxHops !== undefined
      ? { a2aMaxHops: record.a2aMaxHops }
      : {}),
    ...(record.a2aMaxTrust !== undefined
      ? { a2aMaxTrust: record.a2aMaxTrust }
      : {}),
    ...(record.a2aMaxTurns !== undefined
      ? { a2aMaxTurns: record.a2aMaxTurns }
      : {}),
    ...(record.a2aMaxWakesPerHour !== undefined
      ? { a2aMaxWakesPerHour: record.a2aMaxWakesPerHour }
      : {}),
    allowedCliProviders: record.allowedCliProviders,
    allowedEgressDomains: record.allowedEgressDomains,
    autoModePolicy: record.autoModePolicy,
    egressMode: record.egressMode,
    enforceFailClosed: record.enforceFailClosed,
    expiresAt: record.expiresAt,
    ...(record.insightSharingLevel !== undefined
      ? { insightSharingLevel: record.insightSharingLevel }
      : {}),
    issuedAt: record.issuedAt,
    keyId: record.keyId,
    maxAutonomousShellRisk: record.maxAutonomousShellRisk,
    offlineGraceSecs: record.offlineGraceSecs,
    orgId: record.orgId,
    policyVersion: record.policyVersion,
    updatedAt: record.updatedAt,
    yoloMode: record.yoloMode,
  };
  const sorted: Record<string, unknown> = {};
  for (const key of Object.keys(entries).sort()) {
    sorted[key] = entries[key];
  }
  return `${ORG_POLICY_PAYLOAD_PREFIX}${JSON.stringify(sorted)}`;
}

export function decodeFixedKeyOrSigBytes(
  raw: string,
  expectedLen: number,
): Uint8Array | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.length === expectedLen * 2 && /^[0-9a-fA-F]+$/.test(trimmed)) {
    return hexToBytes(trimmed);
  }
  // Standard base64
  if (/^[A-Za-z0-9+/]+={0,2}$/.test(trimmed)) {
    const decoded = Buffer.from(trimmed, "base64");
    if (decoded.byteLength === expectedLen) return new Uint8Array(decoded);
  }
  // URL-safe base64 (with or without padding)
  if (/^[A-Za-z0-9_-]+={0,2}$/.test(trimmed)) {
    const decoded = Buffer.from(trimmed, "base64url");
    if (decoded.byteLength === expectedLen) return new Uint8Array(decoded);
  }
  return null;
}

export function signOrgPolicy(
  record: OrgPolicyRecord,
  seedHex: string,
): string {
  const seed = hexToBytes(seedHex);
  if (seed.byteLength !== 32) {
    throw new Error(`Ed25519 seed must be 32 bytes, got ${seed.byteLength}`);
  }
  const priv = createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, Buffer.from(seed)]),
    format: "der",
    type: "pkcs8",
  });
  const payload = Buffer.from(canonicalOrgPolicyPayload(record), "utf8");
  return cryptoSign(null, payload, priv).toString("base64");
}

/**
 * Verifies Ed25519 signature, freshness/TTL/offline-grace, and monotonic version
 * 1:1 with `crates/sikemux-remote/src/server/account/orgs.rs::verify_policy_record`.
 */
export function verifyOrgPolicy(
  record: OrgPolicyRecord,
  trustedKeys: ReadonlyMap<string, Uint8Array>,
  options: OrgPolicyVerifyOptions,
): OrgPolicyVerification {
  const sigRaw = record.signature?.trim() ?? "";
  let sigVerified = false;

  if (!sigRaw) {
    if (options.requireSigned) {
      return {
        status: "tampered",
        reason: "signed org policy is missing required policySignature",
      };
    }
  } else {
    const sigBytes = decodeFixedKeyOrSigBytes(sigRaw, 64);
    if (!sigBytes) {
      return {
        status: "tampered",
        reason:
          "policySignature is malformed (expected 64-byte Ed25519 signature)",
      };
    }
    const keyId = record.keyId?.trim() ?? "";
    const pubKey = keyId ? trustedKeys.get(keyId) : undefined;
    if (!pubKey) {
      return {
        status: "tampered",
        reason: `policy signing key ${keyId || "<missing>"} is not trusted`,
      };
    }
    const pub = createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(pubKey)]),
      format: "der",
      type: "spki",
    });
    const ok = cryptoVerify(
      null,
      Buffer.from(canonicalOrgPolicyPayload(record), "utf8"),
      pub,
      Buffer.from(sigBytes),
    );
    if (!ok) {
      return {
        status: "tampered",
        reason: "policy Ed25519 signature verification failed",
      };
    }
    sigVerified = true;
  }

  if (options.minPolicyVersion !== undefined) {
    if (record.policyVersion === null) {
      return {
        status: "tampered",
        reason: `policy version missing (previously verified v${options.minPolicyVersion})`,
      };
    }
    if (record.policyVersion < options.minPolicyVersion) {
      return {
        status: "tampered",
        reason: `policy version rollback detected (got v${record.policyVersion}, previously verified v${options.minPolicyVersion})`,
      };
    }
  }

  if (
    record.issuedAt !== null &&
    options.nowSecs + ORG_POLICY_CLOCK_SKEW_SECS < record.issuedAt
  ) {
    return {
      status: "stale",
      reason: "policy issuedAt is in the future beyond clock skew",
    };
  }

  if (
    record.issuedAt !== null &&
    record.expiresAt !== null &&
    record.expiresAt <= record.issuedAt
  ) {
    return {
      status: "stale",
      reason: "policy expiresAt is not after issuedAt",
    };
  }

  if (
    record.expiresAt !== null &&
    options.nowSecs > record.expiresAt + ORG_POLICY_CLOCK_SKEW_SECS
  ) {
    return {
      status: "stale",
      reason: "signed policy has expired",
    };
  }

  if (!options.reachable) {
    const grace =
      record.offlineGraceSecs !== null && record.offlineGraceSecs >= 0
        ? Math.min(record.offlineGraceSecs, MAX_ORG_POLICY_OFFLINE_GRACE_SECS)
        : DEFAULT_ORG_POLICY_OFFLINE_GRACE_SECS;
    const anchor = sigVerified
      ? (options.syncedAtSecs ?? record.issuedAt)
      : (options.syncedAtSecs ?? null);
    if (anchor !== null && options.nowSecs > anchor + grace) {
      return {
        status: "stale",
        reason: `offline past the ${grace}s policy grace window without server refresh`,
      };
    }
  }

  return sigVerified ? { status: "valid" } : { status: "unsigned_allowed" };
}
