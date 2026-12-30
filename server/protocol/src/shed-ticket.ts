import {
  createPrivateKey,
  createPublicKey,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";

import {
  base64UrlToBytes,
  bytesToBase64Url,
  hexToBytes,
} from "./cloud-state-crypto.ts";

export const SHED_TICKET_PAYLOAD_PREFIX = "sikemux-shed-ticket|v1|";
export const SHED_POP_SKEW_SECS = 60;

const ED25519_PKCS8_PREFIX = Buffer.from(
  "302e020100300506032b657004220420",
  "hex",
);
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

export interface ShedAccessTicketClaims {
  readonly orgId: string;
  readonly shedId: string;
  readonly memberId: string;
  readonly memberDisplayName: string;
  readonly role: string;
  readonly allowedSpaces: readonly string[];
  readonly scopes: readonly string[];
  readonly clientPublicKey: string;
  readonly revocationEpoch: number;
  readonly issuedAt: number;
  readonly expiresAt: number;
}

export interface ShedAccessTicket extends ShedAccessTicketClaims {
  readonly sig: string;
}

export interface ExpectedShedTicket {
  readonly orgId: string;
  readonly shedId: string;
  readonly minRevocationEpoch: number;
  readonly nowSecs: number;
}

export type ShedTicketRefusal =
  | "invalid_crypto"
  | "cross_org_forbidden"
  | "shed_mismatch"
  | "ticket_revoked"
  | "ticket_expired";

export type ShedTicketCheck =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: ShedTicketRefusal };

/**
 * Exact canonical 11-key sorted JSON payload prefixed with `sikemux-shed-ticket|v1|`,
 * matching `crates/sikemux-accounts/src/shed.rs` and EE `server/src/sheds/auth.ts` 1:1.
 */
export function canonicalShedTicketPayload(
  claims: ShedAccessTicketClaims,
): string {
  const canonical = {
    allowedSpaces: claims.allowedSpaces,
    clientPublicKey: claims.clientPublicKey,
    expiresAt: claims.expiresAt,
    issuedAt: claims.issuedAt,
    memberDisplayName: claims.memberDisplayName,
    memberId: claims.memberId,
    orgId: claims.orgId,
    revocationEpoch: claims.revocationEpoch,
    role: claims.role,
    scopes: claims.scopes,
    shedId: claims.shedId,
  };
  return `${SHED_TICKET_PAYLOAD_PREFIX}${JSON.stringify(canonical)}`;
}

export function shedEnrollPopMessage(
  orgId: string,
  tokenHashHex: string,
  timestampSecs: number,
  publicKeyEncoded: string,
): string {
  return `enroll|${orgId}|${tokenHashHex}|${timestampSecs}|${publicKeyEncoded}`;
}

/**
 * Normalizes a request path to match `crates/sikemux-accounts/src/shed.rs::normalize_shed_request_path`
 * and EE `normalizePath` (trim whitespace, collapse empty/root to `/`, strip trailing slashes,
 * ensure leading `/`).
 */
export function normalizeShedRequestPath(rawPath: string): string {
  const trimmed = rawPath.trim();
  if (trimmed.length === 0 || trimmed === "/") {
    return "/";
  }
  const stripped = trimmed.replace(/\/+$/, "");
  if (stripped.length === 0) {
    return "/";
  }
  return stripped.startsWith("/") ? stripped : `/${stripped}`;
}

export function shedRequestSignatureMessage(
  method: string,
  path: string,
  timestampSecs: number,
  bodySha256Hex: string,
): string {
  return `${method.trim().toUpperCase()}|${normalizeShedRequestPath(path)}|${timestampSecs}|${bodySha256Hex}`;
}

export function signShedMessage(message: string, seedHex: string): string {
  const seed = hexToBytes(seedHex);
  if (seed.byteLength !== 32) {
    throw new Error(`Ed25519 seed must be 32 bytes, got ${seed.byteLength}`);
  }
  const priv = createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, Buffer.from(seed)]),
    format: "der",
    type: "pkcs8",
  });
  const sig = cryptoSign(null, Buffer.from(message, "utf8"), priv);
  return bytesToBase64Url(new Uint8Array(sig));
}

export function verifyShedMessage(
  message: string,
  sigBase64Url: string,
  publicKeyBytes: Uint8Array,
): boolean {
  if (publicKeyBytes.byteLength !== 32) return false;
  let sigBytes: Uint8Array;
  try {
    sigBytes = base64UrlToBytes(sigBase64Url);
  } catch {
    return false;
  }
  if (sigBytes.byteLength !== 64) return false;
  const pub = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(publicKeyBytes)]),
    format: "der",
    type: "spki",
  });
  return cryptoVerify(
    null,
    Buffer.from(message, "utf8"),
    pub,
    Buffer.from(sigBytes),
  );
}

export function signShedAccessTicket(
  claims: ShedAccessTicketClaims,
  seedHex: string,
): ShedAccessTicket {
  const sig = signShedMessage(canonicalShedTicketPayload(claims), seedHex);
  return { ...claims, sig };
}

export function verifyShedAccessTicket(
  ticket: ShedAccessTicket,
  expected: ExpectedShedTicket,
  publicKeyBytes: Uint8Array,
): ShedTicketCheck {
  if (
    !verifyShedMessage(
      canonicalShedTicketPayload(ticket),
      ticket.sig,
      publicKeyBytes,
    )
  ) {
    return { ok: false, code: "invalid_crypto" };
  }
  if (ticket.orgId !== expected.orgId) {
    return { ok: false, code: "cross_org_forbidden" };
  }
  if (ticket.shedId !== expected.shedId) {
    return { ok: false, code: "shed_mismatch" };
  }
  if (ticket.revocationEpoch < expected.minRevocationEpoch) {
    return { ok: false, code: "ticket_revoked" };
  }
  if (ticket.expiresAt <= expected.nowSecs) {
    return { ok: false, code: "ticket_expired" };
  }
  return { ok: true };
}
