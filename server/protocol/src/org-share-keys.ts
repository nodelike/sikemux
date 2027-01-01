import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createPrivateKey,
  createPublicKey,
  diffieHellman,
  hkdfSync,
  randomBytes,
} from "node:crypto";

import {
  base64UrlToBytes,
  bytesToBase64Url,
  bytesToHex,
  hexToBytes,
} from "./cloud-state-crypto.ts";

const X25519_PKCS8_PREFIX = Buffer.from(
  "302e020100300506032b656e04220420",
  "hex",
);
const X25519_SPKI_PREFIX = Buffer.from("302a300506032b656e032100", "hex");

const UUID_HYPHENATED_RE =
  /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const UUID_SIMPLE_RE = /^[0-9a-fA-F]{32}$/;
const SELF_HOSTED_SERVER_ID_RE = /^srv_[0-9a-f]{16}$/;

const CURVE25519_P = (1n << 255n) - 19n;
const EDWARDS_D = modP(
  -121665n * powMod(121666n, CURVE25519_P - 2n, CURVE25519_P),
);

function modP(n: bigint): bigint {
  const r = n % CURVE25519_P;
  return r >= 0n ? r : r + CURVE25519_P;
}

function powMod(base: bigint, exp: bigint, mod: bigint): bigint {
  let result = 1n;
  let b = ((base % mod) + mod) % mod;
  let e = exp;
  while (e > 0n) {
    if (e & 1n) result = (result * b) % mod;
    e >>= 1n;
    b = (b * b) % mod;
  }
  return result;
}

function leBytesToBigInt(bytes: Uint8Array): bigint {
  let out = 0n;
  for (let i = bytes.byteLength - 1; i >= 0; i--) {
    out = (out << 8n) | BigInt(bytes[i] ?? 0);
  }
  return out;
}

function bigIntToLe32(value: bigint): Uint8Array {
  const out = new Uint8Array(32);
  let v = value;
  for (let i = 0; i < 32; i++) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  return out;
}

function parseCanonicalUuid(raw: string): string | null {
  let candidate = raw;
  if (candidate.toLowerCase().startsWith("urn:uuid:")) {
    candidate = candidate.slice("urn:uuid:".length);
  } else if (candidate.startsWith("{") && candidate.endsWith("}")) {
    candidate = candidate.slice(1, -1);
  }
  if (UUID_HYPHENATED_RE.test(candidate)) {
    return candidate.toLowerCase();
  }
  if (UUID_SIMPLE_RE.test(candidate)) {
    const h = candidate.toLowerCase();
    return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
  }
  return null;
}

/**
 * Normalizes an org ID for `orgproj:<orgId>:<projectId>` hashing, matching
 * `crates/sikemux-core/src/server/shares.rs::normalize_raw_org_for_key` 1:1.
 */
export function normalizeOrgForShareKey(orgId: string): string {
  const trimmed = orgId.trim();
  const slash = trimmed.indexOf("/");
  let isNonCloud = false;
  let rawOrg = trimmed;
  if (slash > 0 && slash < trimmed.length - 1) {
    const serverId = trimmed.slice(0, slash).trim();
    const rest = trimmed.slice(slash + 1).trim();
    const isValidServerId =
      serverId === "cloud" || SELF_HOSTED_SERVER_ID_RE.test(serverId);
    if (isValidServerId && rest.length > 0 && !rest.includes("/")) {
      rawOrg = rest;
      isNonCloud = serverId !== "cloud";
    }
  }
  const canonicalUuid = parseCanonicalUuid(rawOrg);
  if (canonicalUuid !== null) {
    return canonicalUuid;
  }
  if (isNonCloud) {
    return rawOrg.toLowerCase();
  }
  return rawOrg;
}

export function orgProjectIdentity(orgId: string, projectId: string): string {
  return `orgproj:${normalizeOrgForShareKey(orgId)}:${projectId.trim()}`;
}

export function orgProjectShareKey(orgId: string, projectId: string): string {
  return createHash("sha256")
    .update(orgProjectIdentity(orgId, projectId), "utf8")
    .digest("hex");
}

export function projectVaultEntryId(kind: string, projectKey: string): string {
  return createHash("sha256")
    .update(`${kind}|${projectKey}`, "utf8")
    .digest("hex")
    .slice(0, 32);
}

export function waitingVaultEntryId(
  kind: string,
  projectKey: string,
  memberId: string,
): string {
  return createHash("sha256")
    .update(`${kind}|${projectKey}|${memberId}`, "utf8")
    .digest("hex")
    .slice(0, 32);
}

export function orgVaultKeyWrapContextV2(
  orgId: string,
  generation: number,
  holderHostKey: string,
): string {
  return `sikemux-org-vault-key|v2|${orgId}|${generation}|${holderHostKey}`;
}

export function orgVaultKeyWrapContextV3(
  orgId: string,
  generation: number,
  holderHostKey: string,
): string {
  return `sikemux-org-vault-key|v3|${orgId}|${generation}|${holderHostKey}`;
}

export function orgVaultEntryAad(
  orgId: string,
  entryId: string,
  kind: string,
  generation: number,
  revision: number,
): string {
  return `sikemux-org-vault-entry|v1|${orgId}|${entryId}|${kind}|${generation}|${revision}`;
}

export function deadDropContext(
  scopeId: string,
  fromHost: string,
  toHost: string,
  messageId: string,
): string {
  return `sikemux-a2a-deaddrop|v1|${scopeId}|${fromHost}|${toHost}|${messageId}`;
}

/**
 * Derives an Ed25519 key's X25519 secret scalar from its 32-byte seed,
 * matching `crates/sikemux-crypto/src/wrap.rs::x25519_secret`.
 */
export function x25519SecretFromEd25519Seed(edSeed: Uint8Array): Uint8Array {
  if (edSeed.byteLength !== 32) {
    throw new Error(`Ed25519 seed must be 32 bytes, got ${edSeed.byteLength}`);
  }
  const digest = createHash("sha512").update(edSeed).digest();
  return new Uint8Array(digest.subarray(0, 32));
}

/**
 * Converts a compressed Ed25519 public key (64 hex chars) into its Montgomery X25519
 * public key using the birational map `u = (1 + y) / (1 - y) mod (2^255 - 19)`,
 * matching `crates/sikemux-crypto/src/wrap.rs::x25519_public`.
 */
export function x25519PublicFromEd25519Hex(edPublicHex: string): Uint8Array {
  const bytes = hexToBytes(edPublicHex);
  if (bytes.byteLength !== 32) {
    throw new Error("Ed25519 public key must be 32 bytes");
  }
  const signBit = ((bytes[31] ?? 0) >> 7) & 1;
  const copy = new Uint8Array(bytes);
  copy[31] = (copy[31] ?? 0) & 0x7f;
  const y = leBytesToBigInt(copy);
  if (y >= CURVE25519_P) {
    throw new Error("Ed25519 y coordinate out of range");
  }
  const num = modP(1n + y);
  const den = modP(1n - y);
  if (den === 0n || num === 0n) {
    throw new Error("Ed25519 low-order identity/order-2 point is invalid");
  }
  const y2 = modP(y * y);
  const uEd = modP(y2 - 1n);
  const vEd = modP(EDWARDS_D * y2 + 1n);
  const x2 = modP(uEd * powMod(vEd, CURVE25519_P - 2n, CURVE25519_P));
  const onCurve =
    x2 === 0n
      ? signBit === 0
      : powMod(x2, (CURVE25519_P - 1n) / 2n, CURVE25519_P) === 1n;
  if (!onCurve) {
    throw new Error("Ed25519 compressed point is not on curve");
  }
  const u = modP(num * powMod(den, CURVE25519_P - 2n, CURVE25519_P));
  return bigIntToLe32(u);
}

export function x25519PublicOf(secret: Uint8Array): Uint8Array {
  if (secret.byteLength !== 32) {
    throw new Error(`X25519 secret must be 32 bytes, got ${secret.byteLength}`);
  }
  const priv = createPrivateKey({
    key: Buffer.concat([X25519_PKCS8_PREFIX, Buffer.from(secret)]),
    format: "der",
    type: "pkcs8",
  });
  const spki = createPublicKey(priv).export({ type: "spki", format: "der" });
  return new Uint8Array(Buffer.from(spki).subarray(-32));
}

function x25519Dh(point: Uint8Array, secret: Uint8Array): Uint8Array {
  const priv = createPrivateKey({
    key: Buffer.concat([X25519_PKCS8_PREFIX, Buffer.from(secret)]),
    format: "der",
    type: "pkcs8",
  });
  const pub = createPublicKey({
    key: Buffer.concat([X25519_SPKI_PREFIX, Buffer.from(point)]),
    format: "der",
    type: "spki",
  });
  const shared = new Uint8Array(
    diffieHellman({ privateKey: priv, publicKey: pub }),
  );
  let nonZero = 0;
  for (const byte of shared) nonZero |= byte;
  if (nonZero === 0) {
    throw new Error("X25519 shared secret is all-zero");
  }
  return shared;
}

function deriveWrapAeadKey(
  shared: Uint8Array,
  context: string,
  senderPub: Uint8Array,
  ephemeralPub: Uint8Array,
): Uint8Array {
  const info = Buffer.concat([
    Buffer.from(senderPub),
    Buffer.from(ephemeralPub),
  ]);
  const okm = hkdfSync(
    "sha256",
    Buffer.from(shared),
    Buffer.from(context, "utf8"),
    info,
    32,
  );
  return new Uint8Array(okm);
}

/**
 * Sender-authenticated X25519 + HKDF-SHA256 + AES-256-GCM sealing matching
 * `crates/sikemux-crypto/src/wrap.rs::seal_from` & `wrap_from` byte-for-byte.
 */
export function sealFromX25519(
  plain: Uint8Array,
  fromSecret: Uint8Array,
  toPublic: Uint8Array,
  context: string,
  options?: {
    readonly ephemeralSecret?: Uint8Array;
    readonly nonce?: Uint8Array;
  },
): string {
  const senderPub = x25519PublicOf(fromSecret);
  const ephemeralSecret =
    options?.ephemeralSecret ?? new Uint8Array(randomBytes(32));
  const ephemeralPub = x25519PublicOf(ephemeralSecret);
  const nonce = options?.nonce ?? new Uint8Array(randomBytes(12));
  if (nonce.byteLength !== 12) {
    throw new Error(`nonce must be 12 bytes, got ${nonce.byteLength}`);
  }
  const shared = new Uint8Array(64);
  shared.set(x25519Dh(toPublic, ephemeralSecret), 0);
  shared.set(x25519Dh(toPublic, fromSecret), 32);
  const aeadKey = deriveWrapAeadKey(shared, context, senderPub, ephemeralPub);

  const cipher = createCipheriv("aes-256-gcm", aeadKey, nonce);
  cipher.setAAD(Buffer.from(context, "utf8"));
  const encrypted = Buffer.concat([cipher.update(plain), cipher.final()]);
  const tag = cipher.getAuthTag();

  const out = Buffer.concat([
    Buffer.from(senderPub),
    Buffer.from(ephemeralPub),
    Buffer.from(nonce),
    encrypted,
    tag,
  ]);
  return bytesToBase64Url(new Uint8Array(out));
}

/**
 * Opens a sender-authenticated X25519 envelope matching
 * `crates/sikemux-crypto/src/wrap.rs::open_from` byte-for-byte.
 */
export function openFromX25519(
  sealed: string,
  recipientSecret: Uint8Array,
  context: string,
): { readonly plaintext: Uint8Array; readonly senderPublic: Uint8Array } {
  const raw = base64UrlToBytes(sealed);
  if (raw.byteLength < 32 + 32 + 12 + 16) {
    throw new Error("Sealed X25519 envelope is truncated");
  }
  const senderPub = raw.subarray(0, 32);
  const ephemeralPub = raw.subarray(32, 64);
  const nonce = raw.subarray(64, 76);
  const ciphertext = raw.subarray(76, raw.byteLength - 16);
  const tag = raw.subarray(raw.byteLength - 16);

  const shared = new Uint8Array(64);
  shared.set(x25519Dh(ephemeralPub, recipientSecret), 0);
  shared.set(x25519Dh(senderPub, recipientSecret), 32);
  const aeadKey = deriveWrapAeadKey(shared, context, senderPub, ephemeralPub);

  const decipher = createDecipheriv("aes-256-gcm", aeadKey, nonce);
  decipher.setAAD(Buffer.from(context, "utf8"));
  decipher.setAuthTag(tag);
  const plaintext = Buffer.concat([
    decipher.update(ciphertext),
    decipher.final(),
  ]);
  return {
    plaintext: new Uint8Array(plaintext),
    senderPublic: new Uint8Array(senderPub),
  };
}

export function sealBoundAesGcm(
  key: Uint8Array,
  context: string,
  plain: Uint8Array,
  explicitNonce?: Uint8Array,
): string {
  if (key.byteLength !== 32) {
    throw new Error(`AES-256-GCM key must be 32 bytes, got ${key.byteLength}`);
  }
  const nonce = explicitNonce ?? new Uint8Array(randomBytes(12));
  if (nonce.byteLength !== 12) {
    throw new Error(`nonce must be 12 bytes, got ${nonce.byteLength}`);
  }
  const cipher = createCipheriv("aes-256-gcm", key, nonce);
  cipher.setAAD(Buffer.from(context, "utf8"));
  const encrypted = Buffer.concat([cipher.update(plain), cipher.final()]);
  const tag = cipher.getAuthTag();
  return bytesToBase64Url(
    new Uint8Array(Buffer.concat([Buffer.from(nonce), encrypted, tag])),
  );
}

export function openBoundAesGcm(
  key: Uint8Array,
  context: string,
  sealed: string,
): Uint8Array {
  if (key.byteLength !== 32) {
    throw new Error(`AES-256-GCM key must be 32 bytes, got ${key.byteLength}`);
  }
  const raw = base64UrlToBytes(sealed);
  if (raw.byteLength < 12 + 16) {
    throw new Error("Sealed payload is truncated");
  }
  const nonce = raw.subarray(0, 12);
  const ciphertext = raw.subarray(12, raw.byteLength - 16);
  const tag = raw.subarray(raw.byteLength - 16);
  const decipher = createDecipheriv("aes-256-gcm", key, nonce);
  decipher.setAAD(Buffer.from(context, "utf8"));
  decipher.setAuthTag(tag);
  return new Uint8Array(
    Buffer.concat([decipher.update(ciphertext), decipher.final()]),
  );
}

export function x25519PublicHex(pub: Uint8Array): string {
  return bytesToHex(pub);
}
