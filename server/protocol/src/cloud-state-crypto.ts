import type { CloudStateSlotType } from "../generated/types.ts";

export const CLOUD_STATE_ENVELOPE_VERSION = 1;
export const CLOUD_STATE_KEY_BYTES = 32;
export const CLOUD_STATE_NONCE_BYTES = 12;
export const CLOUD_STATE_TAG_BYTES = 16;
export const CLOUD_STATE_NONCE_PREFIX_BYTES = 4;
/** 1 MiB plaintext chunk size, aligned with shared/share/cipher.ts AssetSeal layout. */
export const CLOUD_STATE_CHUNK_PLAIN_BYTES = 1024 * 1024;

const encoder = new TextEncoder();

export interface PrfSlotContext {
  userId: string;
  slotId: string;
  slotType?: CloudStateSlotType;
}

export interface ObjectDekContext {
  objectId: string;
  scopeId: string;
  epoch: number;
}

export interface AssetSealCipher {
  readonly chunkPlainBytes: number;
  encryptChunk(
    chunkIndex: number,
    plain: Uint8Array,
    isFinal: boolean,
  ): Promise<Uint8Array>;
  decryptChunk(
    chunkIndex: number,
    cipher: Uint8Array,
    isFinal: boolean,
  ): Promise<Uint8Array>;
  sealBytes(plain: Uint8Array): Promise<Uint8Array>;
  openBytes(cipher: Uint8Array): Promise<Uint8Array>;
  decryptRange(
    plainStart: number,
    plainEnd: number,
    plainSize: number,
    fetchCipherRange: (start: number, end: number) => Promise<Uint8Array>,
  ): Promise<Uint8Array>;
}

function getCrypto(): typeof globalThis.crypto {
  const cryptoObj = globalThis.crypto;
  if (!cryptoObj?.subtle) {
    throw new Error(
      "WebCrypto SubtleCrypto is required for Cloud State crypto",
    );
  }
  return cryptoObj;
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  if (
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength &&
    bytes.buffer instanceof ArrayBuffer
  ) {
    return bytes.buffer;
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy.buffer;
}

export function bytesToBase64Url(bytes: Uint8Array): string {
  let binary = "";
  const step = 0x8000;
  for (let offset = 0; offset < bytes.byteLength; offset += step) {
    const slice = bytes.subarray(offset, offset + step);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

export function base64UrlToBytes(encoded: string): Uint8Array {
  if (!/^[A-Za-z0-9_-]+$/.test(encoded)) {
    throw new Error("Invalid base64url encoding");
  }
  const padLen = (4 - (encoded.length % 4)) % 4;
  const padded =
    encoded.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat(padLen);
  const binary = atob(padded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
  return out;
}

export function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (const b of bytes) out += b.toString(16).padStart(2, "0");
  return out;
}

export function hexToBytes(hex: string): Uint8Array {
  if (hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) {
    throw new Error("Invalid hex string");
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function assertKeyLength(bytes: Uint8Array, label: string): void {
  if (bytes.byteLength !== CLOUD_STATE_KEY_BYTES) {
    throw new Error(
      `${label} must be ${CLOUD_STATE_KEY_BYTES} bytes, got ${bytes.byteLength}`,
    );
  }
}

function assertPositiveEpoch(epoch: number): void {
  if (!Number.isSafeInteger(epoch) || epoch < 1) {
    throw new Error(`epoch must be a positive integer, got ${epoch}`);
  }
}

async function hkdfDeriveBytes(
  ikm: Uint8Array,
  salt: Uint8Array,
  info: Uint8Array,
  lengthBytes: number,
): Promise<Uint8Array> {
  const { subtle } = getCrypto();
  const baseKey = await subtle.importKey(
    "raw",
    toArrayBuffer(ikm),
    "HKDF",
    false,
    ["deriveBits"],
  );
  const bits = await subtle.deriveBits(
    {
      name: "HKDF",
      hash: "SHA-256",
      salt: toArrayBuffer(salt),
      info: toArrayBuffer(info),
    },
    baseKey,
    lengthBytes * 8,
  );
  return new Uint8Array(bits);
}

async function sealEnvelope(
  plaintext: Uint8Array,
  keyBytes: Uint8Array,
  aad: Uint8Array,
  explicitNonce?: Uint8Array,
): Promise<string> {
  assertKeyLength(keyBytes, "wrapping key");
  const cryptoObj = getCrypto();
  const nonce =
    explicitNonce ??
    cryptoObj.getRandomValues(new Uint8Array(CLOUD_STATE_NONCE_BYTES));
  if (nonce.byteLength !== CLOUD_STATE_NONCE_BYTES) {
    throw new Error(`nonce must be ${CLOUD_STATE_NONCE_BYTES} bytes`);
  }
  const key = await cryptoObj.subtle.importKey(
    "raw",
    toArrayBuffer(keyBytes),
    { name: "AES-GCM" },
    false,
    ["encrypt"],
  );
  const cipherBuf = await cryptoObj.subtle.encrypt(
    {
      name: "AES-GCM",
      iv: toArrayBuffer(nonce),
      additionalData: toArrayBuffer(aad),
      tagLength: CLOUD_STATE_TAG_BYTES * 8,
    },
    key,
    toArrayBuffer(plaintext),
  );
  const cipherBytes = new Uint8Array(cipherBuf);
  const out = new Uint8Array(
    1 + CLOUD_STATE_NONCE_BYTES + cipherBytes.byteLength,
  );
  out[0] = CLOUD_STATE_ENVELOPE_VERSION;
  out.set(nonce, 1);
  out.set(cipherBytes, 1 + CLOUD_STATE_NONCE_BYTES);
  return bytesToBase64Url(out);
}

async function openEnvelope(
  envelope: string,
  keyBytes: Uint8Array,
  aad: Uint8Array,
): Promise<Uint8Array> {
  assertKeyLength(keyBytes, "unwrapping key");
  const raw = base64UrlToBytes(envelope);
  const minBytes = 1 + CLOUD_STATE_NONCE_BYTES + CLOUD_STATE_TAG_BYTES;
  if (raw.byteLength < minBytes) {
    throw new Error("Encrypted envelope is truncated");
  }
  if (raw[0] !== CLOUD_STATE_ENVELOPE_VERSION) {
    throw new Error(`Unsupported envelope version ${raw[0]}`);
  }
  const nonce = raw.subarray(1, 1 + CLOUD_STATE_NONCE_BYTES);
  const ciphertext = raw.subarray(1 + CLOUD_STATE_NONCE_BYTES);
  const { subtle } = getCrypto();
  const key = await subtle.importKey(
    "raw",
    toArrayBuffer(keyBytes),
    { name: "AES-GCM" },
    false,
    ["decrypt"],
  );
  const plainBuf = await subtle.decrypt(
    {
      name: "AES-GCM",
      iv: toArrayBuffer(nonce),
      additionalData: toArrayBuffer(aad),
      tagLength: CLOUD_STATE_TAG_BYTES * 8,
    },
    key,
    toArrayBuffer(ciphertext),
  );
  return new Uint8Array(plainBuf);
}

// --- PrfSlot (HKDF-SHA256 + AES-256-GCM) ---

export function prfSlotAadString(context: PrfSlotContext): string {
  const slotType = context.slotType ?? "prf";
  return `sikemux-cloud-state|keybag-slot|v1|${context.userId}|${context.slotId}|${slotType}`;
}

export async function derivePrfSlotKek(
  prfOutput: Uint8Array,
  salt: Uint8Array,
  context: Pick<PrfSlotContext, "userId" | "slotId">,
): Promise<Uint8Array> {
  if (prfOutput.byteLength < 16) {
    throw new Error("prfOutput must be at least 16 bytes");
  }
  if (salt.byteLength < 16) {
    throw new Error("salt must be at least 16 bytes");
  }
  const info = encoder.encode(
    `sikemux-cloud-state|prf-slot|v1|${context.userId}|${context.slotId}`,
  );
  return hkdfDeriveBytes(prfOutput, salt, info, CLOUD_STATE_KEY_BYTES);
}

export async function wrapArkWithPrfSlot(
  ark: Uint8Array,
  kek: Uint8Array,
  context: PrfSlotContext,
  nonce?: Uint8Array,
): Promise<string> {
  assertKeyLength(ark, "ARK");
  const aad = encoder.encode(prfSlotAadString(context));
  return sealEnvelope(ark, kek, aad, nonce);
}

export async function unwrapArkWithPrfSlot(
  wrappedArk: string,
  kek: Uint8Array,
  context: PrfSlotContext,
): Promise<Uint8Array> {
  const aad = encoder.encode(prfSlotAadString(context));
  const ark = await openEnvelope(wrappedArk, kek, aad);
  assertKeyLength(ark, "unwrapped ARK");
  return ark;
}

export async function arkFingerprintHex(ark: Uint8Array): Promise<string> {
  assertKeyLength(ark, "ARK");
  const prefix = encoder.encode("sikemux-cloud-state|ark-fingerprint|v1|");
  const input = new Uint8Array(prefix.byteLength + ark.byteLength);
  input.set(prefix, 0);
  input.set(ark, prefix.byteLength);
  const digest = await getCrypto().subtle.digest(
    "SHA-256",
    toArrayBuffer(input),
  );
  return bytesToHex(new Uint8Array(digest));
}

// --- ObjectDEK Envelope (AAD-bound to objectId, scopeId, epoch) ---

export function objectDekAadString(context: ObjectDekContext): string {
  assertPositiveEpoch(context.epoch);
  return `sikemux-cloud-state|object-dek|v1|${context.scopeId}|${context.epoch}|${context.objectId}`;
}

export async function wrapObjectDek(
  objectDek: Uint8Array,
  scopeEpochKey: Uint8Array,
  context: ObjectDekContext,
  nonce?: Uint8Array,
): Promise<string> {
  assertKeyLength(objectDek, "ObjectDEK");
  const aad = encoder.encode(objectDekAadString(context));
  return sealEnvelope(objectDek, scopeEpochKey, aad, nonce);
}

export async function unwrapObjectDek(
  wrappedDek: string,
  scopeEpochKey: Uint8Array,
  context: ObjectDekContext,
): Promise<Uint8Array> {
  const aad = encoder.encode(objectDekAadString(context));
  const dek = await openEnvelope(wrappedDek, scopeEpochKey, aad);
  assertKeyLength(dek, "unwrapped ObjectDEK");
  return dek;
}

// --- AssetSeal 1 MiB Chunked Encryption & Decryption ---

export function assetSealChunkCount(
  plainSize: number,
  chunkPlainBytes = CLOUD_STATE_CHUNK_PLAIN_BYTES,
): number {
  if (plainSize === 0) return 1;
  return Math.ceil(plainSize / chunkPlainBytes);
}

export function assetSealCipherSize(
  plainSize: number,
  chunkPlainBytes = CLOUD_STATE_CHUNK_PLAIN_BYTES,
): number {
  return (
    plainSize +
    assetSealChunkCount(plainSize, chunkPlainBytes) * CLOUD_STATE_TAG_BYTES
  );
}

export function assetSealChunkCipherRange(
  chunkIndex: number,
  plainSize: number,
  chunkPlainBytes = CLOUD_STATE_CHUNK_PLAIN_BYTES,
): { start: number; end: number; plainLength: number; isFinal: boolean } {
  const totalChunks = assetSealChunkCount(plainSize, chunkPlainBytes);
  if (chunkIndex < 0 || chunkIndex >= totalChunks) {
    throw new Error(
      `chunkIndex ${chunkIndex} out of range (0..${totalChunks - 1})`,
    );
  }
  const plainStart = chunkIndex * chunkPlainBytes;
  const plainLength =
    plainSize === 0 ? 0 : Math.min(chunkPlainBytes, plainSize - plainStart);
  const cipherStride = chunkPlainBytes + CLOUD_STATE_TAG_BYTES;
  const start = chunkIndex * cipherStride;
  const end = start + plainLength + CLOUD_STATE_TAG_BYTES - 1;
  return {
    start,
    end,
    plainLength,
    isFinal: chunkIndex === totalChunks - 1,
  };
}

function buildChunkNonce(prefix: Uint8Array, chunkIndex: number): Uint8Array {
  const nonce = new Uint8Array(CLOUD_STATE_NONCE_BYTES);
  nonce.set(prefix, 0);
  const view = new DataView(nonce.buffer);
  view.setBigUint64(CLOUD_STATE_NONCE_PREFIX_BYTES, BigInt(chunkIndex), false);
  return nonce;
}

function buildChunkAad(
  context: ObjectDekContext,
  chunkIndex: number,
  isFinal: boolean,
): Uint8Array {
  return encoder.encode(
    `sikemux-cloud-state|asset-chunk|v1|${context.scopeId}|${context.epoch}|${context.objectId}|${chunkIndex}|${isFinal ? 1 : 0}`,
  );
}

export async function createAssetSealCipher(
  params: ObjectDekContext & {
    objectDek: Uint8Array;
    chunkPlainBytes?: number;
  },
): Promise<AssetSealCipher> {
  assertKeyLength(params.objectDek, "ObjectDEK");
  assertPositiveEpoch(params.epoch);
  const chunkPlainBytes =
    params.chunkPlainBytes ?? CLOUD_STATE_CHUNK_PLAIN_BYTES;
  if (!Number.isSafeInteger(chunkPlainBytes) || chunkPlainBytes < 1) {
    throw new Error(`chunkPlainBytes must be a positive integer`);
  }

  const salt = encoder.encode(
    `sikemux-cloud-state|asset-seal|v1|${params.scopeId}|${params.epoch}`,
  );
  const info = encoder.encode(params.objectId);
  const material = await hkdfDeriveBytes(
    params.objectDek,
    salt,
    info,
    CLOUD_STATE_KEY_BYTES + CLOUD_STATE_NONCE_PREFIX_BYTES,
  );
  const keyBytes = material.subarray(0, CLOUD_STATE_KEY_BYTES);
  const noncePrefix = material.subarray(
    CLOUD_STATE_KEY_BYTES,
    CLOUD_STATE_KEY_BYTES + CLOUD_STATE_NONCE_PREFIX_BYTES,
  );
  const { subtle } = getCrypto();
  const key = await subtle.importKey(
    "raw",
    toArrayBuffer(keyBytes),
    { name: "AES-GCM" },
    false,
    ["encrypt", "decrypt"],
  );

  const context: ObjectDekContext = {
    objectId: params.objectId,
    scopeId: params.scopeId,
    epoch: params.epoch,
  };

  async function encryptChunk(
    chunkIndex: number,
    plain: Uint8Array,
    isFinal: boolean,
  ): Promise<Uint8Array> {
    if (plain.byteLength > chunkPlainBytes) {
      throw new Error(
        `chunk ${chunkIndex} exceeds chunkPlainBytes (${chunkPlainBytes})`,
      );
    }
    const iv = buildChunkNonce(noncePrefix, chunkIndex);
    const aad = buildChunkAad(context, chunkIndex, isFinal);
    const buf = await subtle.encrypt(
      {
        name: "AES-GCM",
        iv: toArrayBuffer(iv),
        additionalData: toArrayBuffer(aad),
        tagLength: CLOUD_STATE_TAG_BYTES * 8,
      },
      key,
      toArrayBuffer(plain),
    );
    return new Uint8Array(buf);
  }

  async function decryptChunk(
    chunkIndex: number,
    cipher: Uint8Array,
    isFinal: boolean,
  ): Promise<Uint8Array> {
    if (cipher.byteLength < CLOUD_STATE_TAG_BYTES) {
      throw new Error(`chunk ${chunkIndex} is shorter than the GCM tag`);
    }
    const iv = buildChunkNonce(noncePrefix, chunkIndex);
    const aad = buildChunkAad(context, chunkIndex, isFinal);
    const buf = await subtle.decrypt(
      {
        name: "AES-GCM",
        iv: toArrayBuffer(iv),
        additionalData: toArrayBuffer(aad),
        tagLength: CLOUD_STATE_TAG_BYTES * 8,
      },
      key,
      toArrayBuffer(cipher),
    );
    return new Uint8Array(buf);
  }

  async function sealBytes(plain: Uint8Array): Promise<Uint8Array> {
    const totalChunks = assetSealChunkCount(plain.byteLength, chunkPlainBytes);
    const out = new Uint8Array(
      assetSealCipherSize(plain.byteLength, chunkPlainBytes),
    );
    let outOffset = 0;
    for (let i = 0; i < totalChunks; i++) {
      const start = i * chunkPlainBytes;
      const end = Math.min(plain.byteLength, start + chunkPlainBytes);
      const sealed = await encryptChunk(
        i,
        plain.subarray(start, end),
        i === totalChunks - 1,
      );
      out.set(sealed, outOffset);
      outOffset += sealed.byteLength;
    }
    return out;
  }

  async function openBytes(cipher: Uint8Array): Promise<Uint8Array> {
    if (cipher.byteLength < CLOUD_STATE_TAG_BYTES) {
      throw new Error("AssetSeal ciphertext is truncated");
    }
    const cipherStride = chunkPlainBytes + CLOUD_STATE_TAG_BYTES;
    const totalChunks = Math.ceil(cipher.byteLength / cipherStride);
    const chunks: Uint8Array[] = [];
    let totalPlain = 0;
    for (let i = 0; i < totalChunks; i++) {
      const start = i * cipherStride;
      const end = Math.min(cipher.byteLength, start + cipherStride);
      const plain = await decryptChunk(
        i,
        cipher.subarray(start, end),
        i === totalChunks - 1,
      );
      chunks.push(plain);
      totalPlain += plain.byteLength;
    }
    const out = new Uint8Array(totalPlain);
    let offset = 0;
    for (const chunk of chunks) {
      out.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return out;
  }

  async function decryptRange(
    plainStart: number,
    plainEnd: number,
    plainSize: number,
    fetchCipherRange: (start: number, end: number) => Promise<Uint8Array>,
  ): Promise<Uint8Array> {
    if (plainStart < 0 || plainEnd < plainStart || plainEnd >= plainSize) {
      throw new Error(
        `Invalid plain range ${plainStart}-${plainEnd} for size ${plainSize}`,
      );
    }
    const firstChunk = Math.floor(plainStart / chunkPlainBytes);
    const lastChunk = Math.floor(plainEnd / chunkPlainBytes);
    const firstRange = assetSealChunkCipherRange(
      firstChunk,
      plainSize,
      chunkPlainBytes,
    );
    const lastRange = assetSealChunkCipherRange(
      lastChunk,
      plainSize,
      chunkPlainBytes,
    );
    const fetched = await fetchCipherRange(firstRange.start, lastRange.end);
    const expectedFetchLen = lastRange.end - firstRange.start + 1;
    if (fetched.byteLength !== expectedFetchLen) {
      throw new Error(
        `Range fetch returned ${fetched.byteLength} bytes, expected ${expectedFetchLen}`,
      );
    }

    const out = new Uint8Array(plainEnd - plainStart + 1);
    let outOffset = 0;
    let cipherOffset = 0;
    for (let idx = firstChunk; idx <= lastChunk; idx++) {
      const infoRange = assetSealChunkCipherRange(
        idx,
        plainSize,
        chunkPlainBytes,
      );
      const cipherLen = infoRange.plainLength + CLOUD_STATE_TAG_BYTES;
      const plainChunk = await decryptChunk(
        idx,
        fetched.subarray(cipherOffset, cipherOffset + cipherLen),
        infoRange.isFinal,
      );
      cipherOffset += cipherLen;
      const chunkPlainStart = idx * chunkPlainBytes;
      const sliceStart = Math.max(0, plainStart - chunkPlainStart);
      const sliceEnd = Math.min(
        plainChunk.byteLength,
        plainEnd - chunkPlainStart + 1,
      );
      const slice = plainChunk.subarray(sliceStart, sliceEnd);
      out.set(slice, outOffset);
      outOffset += slice.byteLength;
    }
    return out;
  }

  return {
    chunkPlainBytes,
    encryptChunk,
    decryptChunk,
    sealBytes,
    openBytes,
    decryptRange,
  };
}

export async function computeContentHmac(
  objectDek: Uint8Array,
  ciphertext: Uint8Array,
): Promise<string> {
  assertKeyLength(objectDek, "ObjectDEK");
  const hmacKeyBytes = await hkdfDeriveBytes(
    objectDek,
    encoder.encode("sikemux-cloud-state|content-hmac|v1"),
    encoder.encode("hmac"),
    CLOUD_STATE_KEY_BYTES,
  );
  const { subtle } = getCrypto();
  const key = await subtle.importKey(
    "raw",
    toArrayBuffer(hmacKeyBytes),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const mac = await subtle.sign("HMAC", key, toArrayBuffer(ciphertext));
  return bytesToHex(new Uint8Array(mac));
}
