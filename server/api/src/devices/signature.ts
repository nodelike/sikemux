import { createHash, createPublicKey, verify } from "node:crypto";

/** The DER prefix that turns a raw 32-byte Ed25519 key into the form Node reads. */
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/** What a device signs to register: binding the challenge, the account and the key together. */
export function registrationMessage(
  nonce: string,
  userId: string,
  key: string,
): string {
  return `sikemux-register|${nonce}|${userId}|${key}`;
}

/** What a device signs to open a live connection. The prefix keeps it from ever passing for a registration. */
export function liveMessage(nonce: string, key: string): string {
  return `sikemux-live|${nonce}|${key}`;
}

/** What a host signs to open a share connection. */
export function shareMessage(nonce: string, key: string): string {
  return `sikemux-share|${nonce}|${key}`;
}

/** What a host signs to open its webhook connection. */
export function hooksMessage(nonce: string, key: string): string {
  return `sikemux-hooks|${nonce}|${key}`;
}

/** What a Mac signs to watch a shared chat with its host's key. */
export function shareViewerMessage(nonce: string, key: string): string {
  return `sikemux-share-viewer|${nonce}|${key}`;
}

/**
 * What a host, or a phone using the stash, signs to make a request of the API as itself. The body
 * goes in as its SHA-256, in hex. The prefix keeps a phone's signature from passing for a host's.
 */
export function requestMessage(
  signer: "host" | "device",
  method: string,
  pathAndQuery: string,
  time: string,
  bodySha256: string,
): string {
  return `sikemux-${signer}-request|${method}|${pathAndQuery}|${time}|${bodySha256}`;
}

export function bodySha256(body: Uint8Array): string {
  return createHash("sha256").update(body).digest("hex");
}

/** What a phone signs to send its notifications to a token. The token goes in as its SHA-256, in hex. */
export function pushTokenMessage(
  nonce: string,
  key: string,
  token: string,
): string {
  const tokenHash = createHash("sha256").update(token, "utf8").digest("hex");
  return `sikemux-push|${nonce}|${key}|${tokenHash}`;
}

/** What a host signs to bind its ML-KEM-768 vault encapsulation key to its Ed25519 host key. */
export function vaultPqKeyMessage(hostKey: string, pqKey: string): string {
  return `sikemux-vault-pq-key|v1|${hostKey}|${pqKey}`;
}

/** Whether `signature` (hex) is `key`'s (hex) Ed25519 signature over `message`. */
export function signedBy(
  key: string,
  message: string,
  signature: string,
): boolean {
  return verifyEd25519(key, message, Buffer.from(signature, "hex"));
}

/** Whether `signature` (unpadded base64url) is `key`'s (hex) Ed25519 signature over `message`. */
export function signedByBase64Url(
  key: string,
  message: string,
  signature: string,
): boolean {
  return verifyEd25519(key, message, Buffer.from(signature, "base64url"));
}

function verifyEd25519(
  key: string,
  message: string,
  signature: Buffer,
): boolean {
  if (signature.length !== 64) return false;
  try {
    const publicKey = createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, Buffer.from(key, "hex")]),
      format: "der",
      type: "spki",
    });
    return verify(null, Buffer.from(message, "utf8"), publicKey, signature);
  } catch {
    return false;
  }
}
