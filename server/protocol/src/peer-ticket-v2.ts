import {
  createPrivateKey,
  createPublicKey,
  sign as cryptoSign,
  verify as cryptoVerify,
} from "node:crypto";

import { hexToBytes } from "./cloud-state-crypto.ts";

export const PEER_TICKET_V2_VERSION = 2;
export const MAX_PEER_TICKET_V2_LIFETIME_SECS = 15 * 60;
export const PEER_TICKET_CLOCK_SKEW_SECS = 60;
export const MAX_DEAD_DROP_TTL_SECS = 72 * 60 * 60;

const ED25519_PKCS8_PREFIX = Buffer.from(
  "302e020100300506032b657004220420",
  "hex",
);
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

export interface PeerTicketV2Unsigned {
  readonly v: number;
  readonly keyId: string;
  readonly fromOrg: string;
  readonly toOrg: string;
  readonly projectScope?: string | null;
  readonly member: string;
  readonly memberName: string;
  readonly from: string;
  readonly to: string;
  readonly caps: readonly string[];
  readonly revocationEpoch: number;
  readonly issuedAt: number;
  readonly expiresAt: number;
}

export interface PeerTicketV2 extends PeerTicketV2Unsigned {
  readonly signature: string;
}

export interface ExpectedPeerTicketV2 {
  readonly from: string;
  readonly to: string;
  readonly now: number;
  readonly minRevocationEpoch: number;
  readonly offlineGraceSecs?: number;
}

export type PeerTicketV2Refusal =
  | "unsupported_version"
  | "unreadable"
  | "unknown_key"
  | "bad_signature"
  | "too_long"
  | "not_yet_valid"
  | "expired"
  | "revoked"
  | "wrong_host"
  | "wrong_phone";

export type PeerTicketV2Check =
  | { readonly ok: true }
  | { readonly ok: false; readonly refusal: PeerTicketV2Refusal };

const FORBIDDEN_FIELD_CHARS = /[\r\n\0|]/;
const FORBIDDEN_CAP_CHARS = /[\r\n\0|,]/;

function hasInvalidTicketV2Delimiters(ticket: PeerTicketV2Unsigned): boolean {
  const preMemberFields = [
    ticket.keyId,
    ticket.fromOrg,
    ticket.toOrg,
    ticket.projectScope ?? "",
    ticket.member,
    ticket.from,
    ticket.to,
  ];
  if (preMemberFields.some((value) => FORBIDDEN_FIELD_CHARS.test(value))) {
    return true;
  }
  return ticket.caps.some((cap) => FORBIDDEN_CAP_CHARS.test(cap));
}

/**
 * Exact 14-field canonical payload signed by MIT accounts, EE server, and verified by
 * `crates/sikemux-accounts/src/peer.rs::ticket_v2_message`.
 * `memberName` is last so a `|` inside a display name cannot shift any other field.
 */
export function peerTicketV2Message(ticket: PeerTicketV2Unsigned): string {
  return [
    "sikemux-peer",
    "v2",
    ticket.keyId,
    ticket.fromOrg,
    ticket.toOrg,
    ticket.projectScope ?? "",
    ticket.member,
    ticket.from,
    ticket.to,
    ticket.caps.join(","),
    String(ticket.revocationEpoch),
    String(ticket.issuedAt),
    String(ticket.expiresAt),
    ticket.memberName,
  ].join("|");
}

function ed25519PrivateKeyFromSeed(seed: Uint8Array) {
  if (seed.byteLength !== 32) {
    throw new Error(`Ed25519 seed must be 32 bytes, got ${seed.byteLength}`);
  }
  return createPrivateKey({
    key: Buffer.concat([ED25519_PKCS8_PREFIX, Buffer.from(seed)]),
    format: "der",
    type: "pkcs8",
  });
}

function ed25519PublicKeyFromBytes(pub: Uint8Array) {
  if (pub.byteLength !== 32) {
    throw new Error(
      `Ed25519 public key must be 32 bytes, got ${pub.byteLength}`,
    );
  }
  return createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(pub)]),
    format: "der",
    type: "spki",
  });
}

export function ed25519PublicKeyHexFromSeed(seedHex: string): string {
  const priv = ed25519PrivateKeyFromSeed(hexToBytes(seedHex));
  const spki = createPublicKey(priv).export({ type: "spki", format: "der" });
  return Buffer.from(spki).subarray(-32).toString("hex");
}

export function signPeerTicketV2(
  ticket: PeerTicketV2Unsigned,
  seedHex: string,
): PeerTicketV2 {
  if (hasInvalidTicketV2Delimiters(ticket)) {
    throw new Error(
      "PeerTicketV2 contains forbidden delimiter or control character in pre-memberName field or caps",
    );
  }
  const priv = ed25519PrivateKeyFromSeed(hexToBytes(seedHex));
  const payload = Buffer.from(peerTicketV2Message(ticket), "utf8");
  const signature = cryptoSign(null, payload, priv).toString("hex");
  return { ...ticket, signature };
}

/**
 * Verifies a same-org `PeerTicketV2` 1:1 with `crates/sikemux-accounts/src/peer.rs::check_v2`.
 */
export function verifyPeerTicketV2(
  ticket: PeerTicketV2,
  trustedKeys: ReadonlyMap<string, Uint8Array>,
  expected: ExpectedPeerTicketV2,
): PeerTicketV2Check {
  if (ticket.v !== PEER_TICKET_V2_VERSION) {
    return { ok: false, refusal: "unsupported_version" };
  }
  if (
    ticket.fromOrg.trim().length === 0 ||
    ticket.fromOrg !== ticket.toOrg ||
    hasInvalidTicketV2Delimiters(ticket)
  ) {
    return { ok: false, refusal: "unreadable" };
  }
  const key = trustedKeys.get(ticket.keyId);
  if (!key) {
    return { ok: false, refusal: "unknown_key" };
  }
  let sigBytes: Uint8Array;
  try {
    sigBytes = hexToBytes(ticket.signature);
  } catch {
    return { ok: false, refusal: "bad_signature" };
  }
  if (sigBytes.byteLength !== 64) {
    return { ok: false, refusal: "bad_signature" };
  }
  const validSig = cryptoVerify(
    null,
    Buffer.from(peerTicketV2Message(ticket), "utf8"),
    ed25519PublicKeyFromBytes(key),
    Buffer.from(sigBytes),
  );
  if (!validSig) {
    return { ok: false, refusal: "bad_signature" };
  }
  const life = ticket.expiresAt - ticket.issuedAt;
  if (life < 0 || life > MAX_PEER_TICKET_V2_LIFETIME_SECS) {
    return { ok: false, refusal: "too_long" };
  }
  if (expected.now < ticket.issuedAt - PEER_TICKET_CLOCK_SKEW_SECS) {
    return { ok: false, refusal: "not_yet_valid" };
  }
  const grace = Math.min(
    Math.max(expected.offlineGraceSecs ?? 0, 0),
    MAX_DEAD_DROP_TTL_SECS,
  );
  if (expected.now > ticket.expiresAt + PEER_TICKET_CLOCK_SKEW_SECS + grace) {
    return { ok: false, refusal: "expired" };
  }
  if (ticket.revocationEpoch < expected.minRevocationEpoch) {
    return { ok: false, refusal: "revoked" };
  }
  if (ticket.to !== expected.to) {
    return { ok: false, refusal: "wrong_host" };
  }
  if (ticket.from !== expected.from) {
    return { ok: false, refusal: "wrong_phone" };
  }
  return { ok: true };
}
