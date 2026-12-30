export const CLOUD_STATE_PRF_INPUT = "sikemux-cloud-ark-prf|v1";
export const CLOUD_STATE_ENVELOPE_MAGIC = "SKCS";
export const CLOUD_STATE_ENVELOPE_VERSION = 1;
export const CLOUD_STATE_KEY_BYTES = 32;
export const CLOUD_STATE_NONCE_BYTES = 12;
export const CLOUD_STATE_TAG_BYTES = 16;
export const CLOUD_STATE_NONCE_PREFIX_BYTES = 4;
/** 1 MiB plaintext chunk size, matching `sikemux_crypto::asset::CHUNK_PLAIN_BYTES`. */
export const CLOUD_STATE_CHUNK_PLAIN_BYTES = 1024 * 1024;
const ENVELOPE_FIXED_HEADER_LEN = 4 + 1 + 4 + 8 + 2;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

export interface PrfSlotContext {
  account: string;
  generation: number;
  credentialId: string;
}

export interface ObjectDekContext {
  objectId: string;
  scopeId: string;
  epoch: number;
}

export interface AssetSealContext {
  scopeId: string;
  objectId: string;
  blobId: string;
}

export interface ChunkedEnvelopeHeader {
  chunkSize: number;
  plainLen: number;
  blobId: string;
  bodyStart: number;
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

function assertPositiveInt(value: number, label: string): void {
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new Error(`${label} must be a positive integer, got ${value}`);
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

/**
 * Matches `sikemux_crypto::aead::seal_with_nonce`:
 * `base64url_nopad(nonce (12) || AES-256-GCM(key, nonce, aad, plaintext) || tag (16))`.
 */
async function sealBoundBytes(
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
  const out = new Uint8Array(CLOUD_STATE_NONCE_BYTES + cipherBytes.byteLength);
  out.set(nonce, 0);
  out.set(cipherBytes, CLOUD_STATE_NONCE_BYTES);
  return bytesToBase64Url(out);
}

async function openBoundBytes(
  wrapped: string,
  keyBytes: Uint8Array,
  aad: Uint8Array,
): Promise<Uint8Array> {
  assertKeyLength(keyBytes, "unwrapping key");
  const raw = base64UrlToBytes(wrapped);
  const minBytes = CLOUD_STATE_NONCE_BYTES + CLOUD_STATE_TAG_BYTES;
  if (raw.byteLength < minBytes) {
    throw new Error("Encrypted payload is truncated");
  }
  const nonce = raw.subarray(0, CLOUD_STATE_NONCE_BYTES);
  const ciphertext = raw.subarray(CLOUD_STATE_NONCE_BYTES);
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

// --- PrfSlot (HKDF-SHA256 + AES-256-GCM, 1:1 with crates/sikemux-crypto/src/keybag.rs) ---

export function prfSlotContextString(context: PrfSlotContext): string {
  assertPositiveInt(context.generation, "generation");
  return `sikemux-cloud-ark-prf|v1|${context.account}|${context.generation}|${context.credentialId}`;
}

export async function derivePrfSlotKek(
  prfOutput: Uint8Array,
  salt: Uint8Array,
  context: PrfSlotContext,
): Promise<Uint8Array> {
  if (prfOutput.byteLength < 16) {
    throw new Error("prfOutput must be at least 16 bytes");
  }
  if (salt.byteLength < 16) {
    throw new Error("salt must be at least 16 bytes");
  }
  const info = encoder.encode(prfSlotContextString(context));
  return hkdfDeriveBytes(prfOutput, salt, info, CLOUD_STATE_KEY_BYTES);
}

export async function wrapArkWithPrfSlot(
  ark: Uint8Array,
  kek: Uint8Array,
  context: PrfSlotContext,
  nonce?: Uint8Array,
): Promise<string> {
  assertKeyLength(ark, "ARK");
  const aad = encoder.encode(prfSlotContextString(context));
  return sealBoundBytes(ark, kek, aad, nonce);
}

export async function unwrapArkWithPrfSlot(
  wrappedArk: string,
  kek: Uint8Array,
  context: PrfSlotContext,
): Promise<Uint8Array> {
  const aad = encoder.encode(prfSlotContextString(context));
  const ark = await openBoundBytes(wrappedArk, kek, aad);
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

// --- ObjectDEK (AAD-bound to objectId, scopeId, epoch, 1:1 with crates/sikemux-crypto/src/object.rs) ---

export function objectDekContextString(context: ObjectDekContext): string {
  assertPositiveInt(context.epoch, "epoch");
  return `sikemux-cloud-dek|v1|${context.objectId}|${context.scopeId}|${context.epoch}`;
}

export async function wrapObjectDek(
  objectDek: Uint8Array,
  scopeEpochKey: Uint8Array,
  context: ObjectDekContext,
  nonce?: Uint8Array,
): Promise<string> {
  assertKeyLength(objectDek, "ObjectDEK");
  const aad = encoder.encode(objectDekContextString(context));
  return sealBoundBytes(objectDek, scopeEpochKey, aad, nonce);
}

export async function unwrapObjectDek(
  wrappedDek: string,
  scopeEpochKey: Uint8Array,
  context: ObjectDekContext,
): Promise<Uint8Array> {
  const aad = encoder.encode(objectDekContextString(context));
  const dek = await openBoundBytes(wrappedDek, scopeEpochKey, aad);
  assertKeyLength(dek, "unwrapped ObjectDEK");
  return dek;
}

// --- AssetSeal v2 1 MiB Chunked Encryption (1:1 with crates/sikemux-crypto/src/asset.rs) ---

export function assetSealShareName(scopeId: string): string {
  return `cloud|${scopeId}`;
}

export function assetSealAssetId(objectId: string, blobId: string): string {
  return `object|${objectId}|${blobId}`;
}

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
  share: string,
  assetId: string,
  chunkIndex: number,
  isFinal: boolean,
): Uint8Array {
  return encoder.encode(
    `sikemux-share-chunk|v2|${share}|${assetId}|${chunkIndex}|${isFinal ? 1 : 0}`,
  );
}

export async function createAssetSealCipher(
  params: AssetSealContext & {
    objectDek: Uint8Array;
    chunkPlainBytes?: number;
  },
): Promise<AssetSealCipher> {
  assertKeyLength(params.objectDek, "ObjectDEK");
  const chunkPlainBytes =
    params.chunkPlainBytes ?? CLOUD_STATE_CHUNK_PLAIN_BYTES;
  assertPositiveInt(chunkPlainBytes, "chunkPlainBytes");

  const share = assetSealShareName(params.scopeId);
  const assetId = assetSealAssetId(params.objectId, params.blobId);
  const salt = encoder.encode(`sikemux-share-asset|v2|${share}`);
  const info = encoder.encode(assetId);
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
    const aad = buildChunkAad(share, assetId, chunkIndex, isFinal);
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
    const aad = buildChunkAad(share, assetId, chunkIndex, isFinal);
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

// --- SKCS v1 Chunked Envelope & Content HMAC (1:1 with crates/sikemux-remote/src/server/cloud_state/blob.rs) ---

export function parseChunkedEnvelopeHeader(
  prefix: Uint8Array,
): ChunkedEnvelopeHeader {
  if (prefix.byteLength < ENVELOPE_FIXED_HEADER_LEN) {
    throw new Error("cloud state envelope is truncated");
  }
  const magic = decoder.decode(prefix.subarray(0, 4));
  if (magic !== CLOUD_STATE_ENVELOPE_MAGIC) {
    throw new Error("cloud state envelope has invalid magic");
  }
  const version = prefix[4];
  if (version !== CLOUD_STATE_ENVELOPE_VERSION) {
    throw new Error("unsupported cloud state envelope version");
  }
  const view = new DataView(
    prefix.buffer,
    prefix.byteOffset,
    ENVELOPE_FIXED_HEADER_LEN,
  );
  const chunkSize = view.getUint32(5, false);
  if (chunkSize === 0) {
    throw new Error("cloud state envelope has zero chunk size");
  }
  const plainLenBig = view.getBigUint64(9, false);
  const plainLen = Number(plainLenBig);
  if (!Number.isSafeInteger(plainLen)) {
    throw new Error("cloud state envelope plaintext exceeds safe integer");
  }
  const blobIdLen = view.getUint16(17, false);
  const bodyStart = ENVELOPE_FIXED_HEADER_LEN + blobIdLen;
  if (prefix.byteLength < bodyStart) {
    throw new Error("cloud state envelope header exceeds payload length");
  }
  const blobId = decoder.decode(
    prefix.subarray(ENVELOPE_FIXED_HEADER_LEN, bodyStart),
  );
  return { chunkSize, plainLen, blobId, bodyStart };
}

export async function sealChunkedEnvelope(params: {
  objectDek: Uint8Array;
  scopeId: string;
  objectId: string;
  blobId: string;
  plaintext: Uint8Array;
  chunkPlainBytes?: number;
}): Promise<{ envelope: Uint8Array; contentHmac: string }> {
  const chunkSize = params.chunkPlainBytes ?? CLOUD_STATE_CHUNK_PLAIN_BYTES;
  assertPositiveInt(chunkSize, "chunkPlainBytes");
  if (chunkSize > 0xffff_ffff) {
    throw new Error("invalid cloud state chunk size");
  }
  const blobIdBytes = encoder.encode(params.blobId);
  if (blobIdBytes.byteLength > 0xffff) {
    throw new Error("cloud state blob id too long");
  }
  const cipher = await createAssetSealCipher({
    objectDek: params.objectDek,
    scopeId: params.scopeId,
    objectId: params.objectId,
    blobId: params.blobId,
    chunkPlainBytes: chunkSize,
  });
  const body = await cipher.sealBytes(params.plaintext);
  const envelope = new Uint8Array(
    ENVELOPE_FIXED_HEADER_LEN + blobIdBytes.byteLength + body.byteLength,
  );
  envelope.set(encoder.encode(CLOUD_STATE_ENVELOPE_MAGIC), 0);
  envelope[4] = CLOUD_STATE_ENVELOPE_VERSION;
  const view = new DataView(
    envelope.buffer,
    envelope.byteOffset,
    ENVELOPE_FIXED_HEADER_LEN,
  );
  view.setUint32(5, chunkSize, false);
  view.setBigUint64(9, BigInt(params.plaintext.byteLength), false);
  view.setUint16(17, blobIdBytes.byteLength, false);
  envelope.set(blobIdBytes, ENVELOPE_FIXED_HEADER_LEN);
  envelope.set(body, ENVELOPE_FIXED_HEADER_LEN + blobIdBytes.byteLength);
  const contentHmac = await computeContentHmac(params.objectDek, envelope);
  return { envelope, contentHmac };
}

export async function openChunkedEnvelope(params: {
  objectDek: Uint8Array;
  scopeId: string;
  objectId: string;
  envelope: Uint8Array;
  expectedHmac?: string;
}): Promise<Uint8Array> {
  if (params.expectedHmac !== undefined) {
    const ok = await verifyContentHmac(
      params.objectDek,
      params.envelope,
      params.expectedHmac,
    );
    if (!ok) {
      throw new Error("cloud state object content HMAC mismatch");
    }
  }
  const header = parseChunkedEnvelopeHeader(params.envelope);
  const body = params.envelope.subarray(header.bodyStart);
  const expectedCipherLen = assetSealCipherSize(
    header.plainLen,
    header.chunkSize,
  );
  if (body.byteLength !== expectedCipherLen) {
    throw new Error(
      "cloud state envelope ciphertext length does not match header",
    );
  }
  const cipher = await createAssetSealCipher({
    objectDek: params.objectDek,
    scopeId: params.scopeId,
    objectId: params.objectId,
    blobId: header.blobId,
    chunkPlainBytes: header.chunkSize,
  });
  return cipher.openBytes(body);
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

export async function verifyContentHmac(
  objectDek: Uint8Array,
  ciphertext: Uint8Array,
  expectedHex: string,
): Promise<boolean> {
  const actual = await computeContentHmac(objectDek, ciphertext);
  if (actual.length !== expectedHex.length) return false;
  let diff = 0;
  for (let i = 0; i < actual.length; i++) {
    diff |= actual.charCodeAt(i) ^ expectedHex.charCodeAt(i);
  }
  return diff === 0;
}
