import * as nodeCrypto from "node:crypto";
import {
  createCipheriv,
  createDecipheriv,
  createHash,
  createPrivateKey,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  randomBytes,
  type KeyObject,
} from "node:crypto";

import { base64UrlToBytes, bytesToBase64Url } from "./cloud-state-crypto.ts";

export const HOOK_SEAL_V1_VERSION = 0x01;
export const HOOK_SEAL_V2_VERSION = 0x02;
export const HOOK_SEAL_X25519_LEN = 32;
export const HOOK_SEAL_NONCE_LEN = 12;
export const HOOK_SEAL_TAG_LEN = 16;
export const HOOK_SEAL_ML_KEM_768_PUB_LEN = 1184;
export const HOOK_SEAL_ML_KEM_768_CT_LEN = 1088;

const DOMAIN_V1 = Buffer.from("sikemux-hook-seal|v1", "utf8");
const DOMAIN_V2 = Buffer.from("sikemux-hook-seal|v2", "utf8");

// RFC 8410 DER prefixes for raw 32-byte X25519 keys.
const X25519_SPKI_PREFIX = Buffer.from("302a300506032b656e032100", "hex");
const X25519_PKCS8_PREFIX = Buffer.from(
  "302e020100300506032b656e04220420",
  "hex",
);
// FIPS 203 ML-KEM-768 SPKI prefix (22 bytes + 1184 raw ek bytes = 1206 bytes).
const ML_KEM_768_SPKI_PREFIX = Buffer.from(
  "308204b2300b0609608648016503040402038204a100",
  "hex",
);

/** RFC 7748 low-order X25519 points rejected at key parse and DH time. */
const LOW_ORDER_X25519 = [
  Buffer.alloc(32, 0),
  Buffer.from([1, ...new Array<number>(31).fill(0)]),
  Buffer.from(
    "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
    "hex",
  ),
  Buffer.from(
    "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
    "hex",
  ),
  Buffer.from(
    "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "hex",
  ),
  Buffer.from(
    "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "hex",
  ),
  Buffer.from(
    "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "hex",
  ),
];

export interface HookSealContext {
  hookId: string;
  scopeId: string;
  sealPubkeyId: string;
}

export interface ParsedHookSealPubkey {
  x25519: Buffer;
  pq: Buffer | null;
}

export interface HookSealKeyPair {
  x25519Public: Buffer;
  x25519Secret: Buffer;
  pqPublic: Buffer | null;
  pqPrivateKey: KeyObject | null;
  encodedPublic: string;
  pubkeyId: string;
}

export interface SealedHookPayloadPlain {
  method: "post" | "put" | "patch";
  headers: { name: string; value: string }[];
  query: string;
  /** Standard base64-encoded body bytes. */
  body: string;
}

type NodeEncapsulate = (key: KeyObject) => {
  ciphertext: Buffer;
  sharedKey: Buffer;
};
type NodeDecapsulate = (key: KeyObject, ciphertext: Buffer) => Buffer;

const maybeEncapsulate = (
  nodeCrypto as unknown as { encapsulate?: NodeEncapsulate }
).encapsulate;
const maybeDecapsulate = (
  nodeCrypto as unknown as { decapsulate?: NodeDecapsulate }
).decapsulate;

export function supportsNodeMlKem768(): boolean {
  return (
    typeof maybeEncapsulate === "function" &&
    typeof maybeDecapsulate === "function"
  );
}

function isAllZero(bytes: Uint8Array): boolean {
  let acc = 0;
  for (const byte of bytes) acc |= byte;
  return acc === 0;
}

function isLowOrderPoint(point: Buffer): boolean {
  for (const bad of LOW_ORDER_X25519) {
    if (point.equals(bad)) return true;
  }
  return false;
}

function x25519PublicFromRaw(raw: Buffer): KeyObject {
  return createPublicKey({
    key: Buffer.concat([X25519_SPKI_PREFIX, raw]),
    format: "der",
    type: "spki",
  });
}

function x25519PrivateFromRaw(raw: Buffer): KeyObject {
  return createPrivateKey({
    key: Buffer.concat([X25519_PKCS8_PREFIX, raw]),
    format: "der",
    type: "pkcs8",
  });
}

function x25519RawPublic(key: KeyObject): Buffer {
  const der = key.export({ format: "der", type: "spki" });
  return Buffer.from(der.subarray(der.length - HOOK_SEAL_X25519_LEN));
}

function x25519RawPrivate(key: KeyObject): Buffer {
  const der = key.export({ format: "der", type: "pkcs8" });
  return Buffer.from(der.subarray(der.length - HOOK_SEAL_X25519_LEN));
}

function computeDh(privateKey: KeyObject, publicRaw: Buffer): Buffer {
  if (publicRaw.length !== HOOK_SEAL_X25519_LEN || isLowOrderPoint(publicRaw)) {
    throw new Error("Invalid X25519 public key");
  }
  const shared = diffieHellman({
    privateKey,
    publicKey: x25519PublicFromRaw(publicRaw),
  });
  if (shared.length !== HOOK_SEAL_X25519_LEN || isAllZero(shared)) {
    throw new Error("Low-order X25519 shared secret rejected");
  }
  return shared;
}

export function defaultHookSealPubkeyId(encodedPubkey: string): string {
  return createHash("sha256")
    .update(encodedPubkey, "utf8")
    .digest("hex")
    .slice(0, 16);
}

/**
 * Parses a hook seal public key:
 * - `<x25519_b64url>` (32 bytes)
 * - `<x25519_b64url>.<mlkem768_b64url>` (32 bytes + 1184 bytes)
 */
export function parseHookSealPubkey(encoded: string): ParsedHookSealPubkey {
  const parts = encoded.split(".");
  if (parts.length !== 1 && parts.length !== 2) {
    throw new Error("Invalid hook seal public key format");
  }
  const x25519 = Buffer.from(base64UrlToBytes(parts[0] ?? ""));
  if (x25519.length !== HOOK_SEAL_X25519_LEN || isLowOrderPoint(x25519)) {
    throw new Error("Invalid X25519 hook seal public key");
  }
  let pq: Buffer | null = null;
  if (parts.length === 2) {
    pq = Buffer.from(base64UrlToBytes(parts[1] ?? ""));
    if (pq.length !== HOOK_SEAL_ML_KEM_768_PUB_LEN) {
      throw new Error("Invalid ML-KEM-768 hook seal public key");
    }
  }
  return { x25519, pq };
}

export function encodeHookSealPubkey(
  x25519Public: Uint8Array,
  pqPublic?: Uint8Array | null,
): string {
  if (x25519Public.byteLength !== HOOK_SEAL_X25519_LEN) {
    throw new Error("X25519 public key must be 32 bytes");
  }
  const base = bytesToBase64Url(x25519Public);
  if (!pqPublic) return base;
  if (pqPublic.byteLength !== HOOK_SEAL_ML_KEM_768_PUB_LEN) {
    throw new Error("ML-KEM-768 public key must be 1184 bytes");
  }
  return `${base}.${bytesToBase64Url(pqPublic)}`;
}

export function generateHookSealKeyPair(
  options: { includePq?: boolean } = {},
): HookSealKeyPair {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  const x25519Public = x25519RawPublic(publicKey);
  const x25519Secret = x25519RawPrivate(privateKey);
  let pqPublic: Buffer | null = null;
  let pqPrivateKey: KeyObject | null = null;
  if ((options.includePq ?? true) && supportsNodeMlKem768()) {
    try {
      const pqPair = (
        generateKeyPairSync as unknown as (type: string) => {
          publicKey: KeyObject;
          privateKey: KeyObject;
        }
      )("ml-kem-768");
      const spki = pqPair.publicKey.export({ format: "der", type: "spki" });
      pqPublic = Buffer.from(
        spki.subarray(spki.length - HOOK_SEAL_ML_KEM_768_PUB_LEN),
      );
      pqPrivateKey = pqPair.privateKey;
    } catch {
      pqPublic = null;
      pqPrivateKey = null;
    }
  }
  const encodedPublic = encodeHookSealPubkey(x25519Public, pqPublic);
  return {
    x25519Public,
    x25519Secret,
    pqPublic,
    pqPrivateKey,
    encodedPublic,
    pubkeyId: defaultHookSealPubkeyId(encodedPublic),
  };
}

function v1Context(context: HookSealContext): Buffer {
  return Buffer.from(
    `sikemux-hook-seal|v1|${context.hookId}|${context.scopeId}|${context.sealPubkeyId}`,
    "utf8",
  );
}

function v2Context(context: HookSealContext): Buffer {
  return Buffer.from(
    `sikemux-hook-seal|v2|${context.hookId}|${context.scopeId}|${context.sealPubkeyId}`,
    "utf8",
  );
}

function deriveV1Key(
  shared: Buffer,
  ephPub: Buffer,
  recipientPub: Buffer,
  ctx: Buffer,
): Buffer {
  const info = Buffer.concat([
    DOMAIN_V1,
    Buffer.from([HOOK_SEAL_V1_VERSION]),
    ephPub,
    recipientPub,
    ctx,
  ]);
  return Buffer.from(hkdfSync("sha256", shared, ctx, info, 32));
}

function buildV1Aad(ephPub: Buffer, ctx: Buffer): Buffer {
  return Buffer.concat([
    DOMAIN_V1,
    Buffer.from([HOOK_SEAL_V1_VERSION]),
    ephPub,
    ctx,
  ]);
}

function deriveV2Key(
  ssPq: Buffer,
  ssEph: Buffer,
  ephPub: Buffer,
  recipientPub: Buffer,
  recipientPqPub: Buffer,
  pqCt: Buffer,
  ctx: Buffer,
): Buffer {
  const ikm = Buffer.concat([ssPq, ssEph]);
  const pqPubHash = createHash("sha256").update(recipientPqPub).digest();
  const pqCtHash = createHash("sha256").update(pqCt).digest();
  const info = Buffer.concat([
    DOMAIN_V2,
    Buffer.from([HOOK_SEAL_V2_VERSION]),
    ephPub,
    recipientPub,
    pqPubHash,
    pqCtHash,
    ctx,
  ]);
  try {
    return Buffer.from(hkdfSync("sha256", ikm, ctx, info, 32));
  } finally {
    ikm.fill(0);
  }
}

function buildV2Aad(ephPub: Buffer, pqCt: Buffer, ctx: Buffer): Buffer {
  const pqCtHash = createHash("sha256").update(pqCt).digest();
  return Buffer.concat([
    DOMAIN_V2,
    Buffer.from([HOOK_SEAL_V2_VERSION]),
    ephPub,
    pqCtHash,
    ctx,
  ]);
}

export interface SealDeterministicOverrides {
  ephemeralSecret?: Uint8Array;
  nonce?: Uint8Array;
  forceV1?: boolean;
}

/**
 * Seals raw plaintext bytes at cloud ingress for a scope's public seal key.
 * Uses hybrid X25519 + ML-KEM-768 (v2) when a PQ public key is registered and
 * the Node runtime supports ML-KEM-768, otherwise falls back to X25519-ECIES (v1).
 */
export function sealHookPayload(
  plaintext: Uint8Array,
  encodedPubkey: string,
  context: HookSealContext,
  overrides: SealDeterministicOverrides = {},
): string {
  const recipient = parseHookSealPubkey(encodedPubkey);
  let ephPrivate: KeyObject;
  let ephPub: Buffer;
  if (overrides.ephemeralSecret) {
    const rawSec = Buffer.from(overrides.ephemeralSecret);
    if (rawSec.length !== HOOK_SEAL_X25519_LEN) {
      throw new Error("Ephemeral secret must be 32 bytes");
    }
    ephPrivate = x25519PrivateFromRaw(rawSec);
    ephPub = x25519RawPublic(createPublicKey(ephPrivate));
  } else {
    const eph = generateKeyPairSync("x25519");
    ephPrivate = eph.privateKey;
    ephPub = x25519RawPublic(eph.publicKey);
  }

  const nonce = overrides.nonce
    ? Buffer.from(overrides.nonce)
    : randomBytes(HOOK_SEAL_NONCE_LEN);
  if (nonce.length !== HOOK_SEAL_NONCE_LEN) {
    throw new Error("Nonce must be 12 bytes");
  }

  const ssEph = computeDh(ephPrivate, recipient.x25519);
  try {
    if (
      !overrides.forceV1 &&
      recipient.pq !== null &&
      typeof maybeEncapsulate === "function"
    ) {
      let encapsulated: { ciphertext: Buffer; sharedKey: Buffer } | null = null;
      try {
        const pqPubKey = createPublicKey({
          key: Buffer.concat([ML_KEM_768_SPKI_PREFIX, recipient.pq]),
          format: "der",
          type: "spki",
        });
        encapsulated = maybeEncapsulate(pqPubKey);
      } catch {
        encapsulated = null;
      }
      if (
        encapsulated &&
        encapsulated.ciphertext.length === HOOK_SEAL_ML_KEM_768_CT_LEN &&
        encapsulated.sharedKey.length === 32
      ) {
        const ctx = v2Context(context);
        const key = deriveV2Key(
          encapsulated.sharedKey,
          ssEph,
          ephPub,
          recipient.x25519,
          recipient.pq,
          encapsulated.ciphertext,
          ctx,
        );
        try {
          const aad = buildV2Aad(ephPub, encapsulated.ciphertext, ctx);
          const cipher = createCipheriv("aes-256-gcm", key, nonce);
          cipher.setAAD(aad);
          const ct = Buffer.concat([cipher.update(plaintext), cipher.final()]);
          const tag = cipher.getAuthTag();
          const out = Buffer.concat([
            Buffer.from([HOOK_SEAL_V2_VERSION]),
            ephPub,
            encapsulated.ciphertext,
            nonce,
            ct,
            tag,
          ]);
          return bytesToBase64Url(out);
        } finally {
          key.fill(0);
          encapsulated.sharedKey.fill(0);
        }
      }
    }

    const ctx = v1Context(context);
    const key = deriveV1Key(ssEph, ephPub, recipient.x25519, ctx);
    try {
      const aad = buildV1Aad(ephPub, ctx);
      const cipher = createCipheriv("aes-256-gcm", key, nonce);
      cipher.setAAD(aad);
      const ct = Buffer.concat([cipher.update(plaintext), cipher.final()]);
      const tag = cipher.getAuthTag();
      const out = Buffer.concat([
        Buffer.from([HOOK_SEAL_V1_VERSION]),
        ephPub,
        nonce,
        ct,
        tag,
      ]);
      return bytesToBase64Url(out);
    } finally {
      key.fill(0);
    }
  } finally {
    ssEph.fill(0);
  }
}

export function openHookPayload(
  sealed: string,
  keyPair: Pick<
    HookSealKeyPair,
    "x25519Public" | "x25519Secret" | "pqPublic" | "pqPrivateKey"
  >,
  context: HookSealContext,
): Buffer {
  const raw = Buffer.from(base64UrlToBytes(sealed));
  if (raw.length < 1) throw new Error("Empty sealed hook payload");
  const version = raw[0];
  const privateKey = x25519PrivateFromRaw(keyPair.x25519Secret);

  if (version === HOOK_SEAL_V1_VERSION) {
    const minLen =
      1 + HOOK_SEAL_X25519_LEN + HOOK_SEAL_NONCE_LEN + HOOK_SEAL_TAG_LEN;
    if (raw.length < minLen) throw new Error("Truncated v1 hook seal envelope");
    const ephPub = raw.subarray(1, 1 + HOOK_SEAL_X25519_LEN);
    const nonce = raw.subarray(
      1 + HOOK_SEAL_X25519_LEN,
      1 + HOOK_SEAL_X25519_LEN + HOOK_SEAL_NONCE_LEN,
    );
    const ctAndTag = raw.subarray(
      1 + HOOK_SEAL_X25519_LEN + HOOK_SEAL_NONCE_LEN,
    );
    const ct = ctAndTag.subarray(0, ctAndTag.length - HOOK_SEAL_TAG_LEN);
    const tag = ctAndTag.subarray(ctAndTag.length - HOOK_SEAL_TAG_LEN);

    const ssEph = computeDh(privateKey, ephPub);
    const ctx = v1Context(context);
    const key = deriveV1Key(ssEph, ephPub, keyPair.x25519Public, ctx);
    try {
      const decipher = createDecipheriv("aes-256-gcm", key, nonce);
      decipher.setAAD(buildV1Aad(ephPub, ctx));
      decipher.setAuthTag(tag);
      return Buffer.concat([decipher.update(ct), decipher.final()]);
    } finally {
      ssEph.fill(0);
      key.fill(0);
    }
  }

  if (version === HOOK_SEAL_V2_VERSION) {
    if (
      !keyPair.pqPrivateKey ||
      !keyPair.pqPublic ||
      typeof maybeDecapsulate !== "function"
    ) {
      throw new Error("ML-KEM-768 private key required to open v2 hook seal");
    }
    const headerLen = 1 + HOOK_SEAL_X25519_LEN + HOOK_SEAL_ML_KEM_768_CT_LEN;
    if (raw.length < headerLen + HOOK_SEAL_NONCE_LEN + HOOK_SEAL_TAG_LEN) {
      throw new Error("Truncated v2 hook seal envelope");
    }
    const ephPub = raw.subarray(1, 1 + HOOK_SEAL_X25519_LEN);
    const pqCt = raw.subarray(1 + HOOK_SEAL_X25519_LEN, headerLen);
    const nonce = raw.subarray(headerLen, headerLen + HOOK_SEAL_NONCE_LEN);
    const ctAndTag = raw.subarray(headerLen + HOOK_SEAL_NONCE_LEN);
    const ct = ctAndTag.subarray(0, ctAndTag.length - HOOK_SEAL_TAG_LEN);
    const tag = ctAndTag.subarray(ctAndTag.length - HOOK_SEAL_TAG_LEN);

    const ssEph = computeDh(privateKey, ephPub);
    const ssPq = maybeDecapsulate(keyPair.pqPrivateKey, pqCt);
    const ctx = v2Context(context);
    const key = deriveV2Key(
      ssPq,
      ssEph,
      ephPub,
      keyPair.x25519Public,
      keyPair.pqPublic,
      pqCt,
      ctx,
    );
    try {
      const decipher = createDecipheriv("aes-256-gcm", key, nonce);
      decipher.setAAD(buildV2Aad(ephPub, pqCt, ctx));
      decipher.setAuthTag(tag);
      return Buffer.concat([decipher.update(ct), decipher.final()]);
    } finally {
      ssEph.fill(0);
      ssPq.fill(0);
      key.fill(0);
    }
  }

  throw new Error(`Unsupported hook seal version ${version}`);
}
