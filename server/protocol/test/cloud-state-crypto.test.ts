import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import {
  arkFingerprintHex,
  assetSealAssetId,
  assetSealChunkCount,
  assetSealCipherSize,
  assetSealShareName,
  base64UrlToBytes,
  bytesToBase64Url,
  CLOUD_STATE_CHUNK_PLAIN_BYTES,
  CLOUD_STATE_PRF_INPUT,
  computeContentHmac,
  createAssetSealCipher,
  derivePrfSlotKek,
  objectDekContextString,
  openChunkedEnvelope,
  parseChunkedEnvelopeHeader,
  prfSlotContextString,
  sealChunkedEnvelope,
  unwrapArkWithPrfSlot,
  unwrapObjectDek,
  verifyContentHmac,
  wrapArkWithPrfSlot,
  wrapObjectDek,
} from "../src/cloud-state-crypto.ts";

interface CloudStateVector {
  account: string;
  generation: number;
  rootKey: string;
  arkFingerprintHex: string;
  prfSlot: {
    prfInput: string;
    prfOutput: string;
    context: string;
    key: string;
    nonce: string;
    slot: {
      kind: "prf";
      credentialId: string;
      salt: string;
      wrapped: string;
    };
  };
  objectDek: {
    kek: string;
    dek: string;
    objectId: string;
    scopeId: string;
    epoch: number;
    context: string;
    nonce: string;
    wrapped: string;
  };
  personalObjectDek: {
    kek: string;
    dek: string;
    objectId: string;
    scopeId: string;
    epoch: number;
    context: string;
    nonce: string;
    wrapped: string;
  };
  assetSeal: {
    dek: string;
    scopeId: string;
    objectId: string;
    blobId: string;
    share: string;
    assetId: string;
    defaultChunkSize: number;
    chunkSize: number;
    plain: string;
    chunks: string[];
    rawCiphertextContentHmacHex: string;
  };
  chunkedEnvelope: {
    dek: string;
    scopeId: string;
    objectId: string;
    blobId: string;
    chunkSize: number;
    plain: string;
    envelope: string;
    contentHmacHex: string;
  };
}

const vector: CloudStateVector = JSON.parse(
  readFileSync(
    join(import.meta.dirname, "../vectors/cloud-state.json"),
    "utf8",
  ),
);

describe("cloud-state WebCrypto parity with crates/sikemux-crypto", () => {
  it("matches the shared PrfSlot HKDF-SHA256 + AES-256-GCM vector and ARK fingerprint", async () => {
    const v = vector.prfSlot;
    expect(
      bytesToBase64Url(new TextEncoder().encode(CLOUD_STATE_PRF_INPUT)),
    ).toBe(v.prfInput);

    const ctx = {
      account: vector.account,
      generation: vector.generation,
      credentialId: v.slot.credentialId,
    };
    expect(prfSlotContextString(ctx)).toBe(v.context);

    const kek = await derivePrfSlotKek(
      base64UrlToBytes(v.prfOutput),
      base64UrlToBytes(v.slot.salt),
      ctx,
    );
    expect(bytesToBase64Url(kek)).toBe(v.key);

    const ark = base64UrlToBytes(vector.rootKey);
    expect(await arkFingerprintHex(ark)).toBe(vector.arkFingerprintHex);

    const wrapped = await wrapArkWithPrfSlot(
      ark,
      kek,
      ctx,
      base64UrlToBytes(v.nonce),
    );
    expect(wrapped).toBe(v.slot.wrapped);

    const unwrapped = await unwrapArkWithPrfSlot(v.slot.wrapped, kek, ctx);
    expect(bytesToBase64Url(unwrapped)).toBe(vector.rootKey);

    // Binding checks: wrong account, wrong generation, or wrong credentialId must fail GCM auth.
    await expect(
      unwrapArkWithPrfSlot(v.slot.wrapped, kek, {
        ...ctx,
        account: "user_other",
      }),
    ).rejects.toThrow();
    await expect(
      unwrapArkWithPrfSlot(v.slot.wrapped, kek, {
        ...ctx,
        generation: ctx.generation + 1,
      }),
    ).rejects.toThrow();
    await expect(
      unwrapArkWithPrfSlot(v.slot.wrapped, kek, {
        ...ctx,
        credentialId: "other_cred",
      }),
    ).rejects.toThrow();
  });

  it("matches the shared ObjectDEK vectors (org + personal) and binds AAD", async () => {
    for (const v of [vector.objectDek, vector.personalObjectDek]) {
      const ctx = {
        objectId: v.objectId,
        scopeId: v.scopeId,
        epoch: v.epoch,
      };
      expect(objectDekContextString(ctx)).toBe(v.context);

      const kek = base64UrlToBytes(v.kek);
      const dek = base64UrlToBytes(v.dek);
      const wrapped = await wrapObjectDek(
        dek,
        kek,
        ctx,
        base64UrlToBytes(v.nonce),
      );
      expect(wrapped).toBe(v.wrapped);

      const unwrapped = await unwrapObjectDek(v.wrapped, kek, ctx);
      expect(bytesToBase64Url(unwrapped)).toBe(v.dek);

      await expect(
        unwrapObjectDek(v.wrapped, kek, { ...ctx, objectId: "obj_other" }),
      ).rejects.toThrow();
      await expect(
        unwrapObjectDek(v.wrapped, kek, { ...ctx, scopeId: "org_other" }),
      ).rejects.toThrow();
      await expect(
        unwrapObjectDek(v.wrapped, kek, { ...ctx, epoch: ctx.epoch + 1 }),
      ).rejects.toThrow();
    }
  });

  it("matches the shared AssetSeal v2 chunks and rejects truncation and tampering", async () => {
    const v = vector.assetSeal;
    expect(assetSealShareName(v.scopeId)).toBe(v.share);
    expect(assetSealAssetId(v.objectId, v.blobId)).toBe(v.assetId);
    expect(CLOUD_STATE_CHUNK_PLAIN_BYTES).toBe(v.defaultChunkSize);

    const dek = base64UrlToBytes(v.dek);
    const plain = base64UrlToBytes(v.plain);
    const cipher = await createAssetSealCipher({
      objectDek: dek,
      scopeId: v.scopeId,
      objectId: v.objectId,
      blobId: v.blobId,
      chunkPlainBytes: v.chunkSize,
    });

    const sealed = await cipher.sealBytes(plain);
    const expectedChunks = v.chunks.map((c) => base64UrlToBytes(c));
    const expectedRaw = new Uint8Array(
      expectedChunks.reduce((sum, c) => sum + c.byteLength, 0),
    );
    let offset = 0;
    for (const chunk of expectedChunks) {
      expectedRaw.set(chunk, offset);
      offset += chunk.byteLength;
    }

    expect(bytesToBase64Url(sealed)).toBe(bytesToBase64Url(expectedRaw));
    expect(await computeContentHmac(dek, sealed)).toBe(
      v.rawCiphertextContentHmacHex,
    );
    expect(
      await verifyContentHmac(dek, sealed, v.rawCiphertextContentHmacHex),
    ).toBe(true);

    const opened = await cipher.openBytes(expectedRaw);
    expect(bytesToBase64Url(opened)).toBe(v.plain);

    // Truncating final chunks fails because non-final chunk AAD has isFinal=0.
    const truncated = sealed.subarray(0, v.chunkSize + 16);
    await expect(cipher.openBytes(truncated)).rejects.toThrow();

    // Flipping any byte fails GCM authentication.
    const tampered = new Uint8Array(sealed);
    const lastIdx = tampered.byteLength - 1;
    tampered[lastIdx] = (tampered[lastIdx] ?? 0) ^ 0xff;
    await expect(cipher.openBytes(tampered)).rejects.toThrow();
  });

  it("matches the shared SKCS v1 chunked envelope + content HMAC vector", async () => {
    const v = vector.chunkedEnvelope;
    const dek = base64UrlToBytes(v.dek);
    const plain = base64UrlToBytes(v.plain);
    const expectedEnvelope = base64UrlToBytes(v.envelope);

    const sealed = await sealChunkedEnvelope({
      objectDek: dek,
      scopeId: v.scopeId,
      objectId: v.objectId,
      blobId: v.blobId,
      plaintext: plain,
      chunkPlainBytes: v.chunkSize,
    });
    expect(bytesToBase64Url(sealed.envelope)).toBe(v.envelope);
    expect(sealed.contentHmac).toBe(v.contentHmacHex);

    const header = parseChunkedEnvelopeHeader(expectedEnvelope);
    expect(header.chunkSize).toBe(v.chunkSize);
    expect(header.plainLen).toBe(plain.byteLength);
    expect(header.blobId).toBe(v.blobId);

    const opened = await openChunkedEnvelope({
      objectDek: dek,
      scopeId: v.scopeId,
      objectId: v.objectId,
      envelope: expectedEnvelope,
      expectedHmac: v.contentHmacHex,
    });
    expect(bytesToBase64Url(opened)).toBe(v.plain);

    // Negative: bad HMAC, wrong scope, tampered header version, truncated envelope.
    await expect(
      openChunkedEnvelope({
        objectDek: dek,
        scopeId: v.scopeId,
        objectId: v.objectId,
        envelope: expectedEnvelope,
        expectedHmac: "0".repeat(64),
      }),
    ).rejects.toThrow("HMAC");

    await expect(
      openChunkedEnvelope({
        objectDek: dek,
        scopeId: "org_other",
        objectId: v.objectId,
        envelope: expectedEnvelope,
      }),
    ).rejects.toThrow();

    const badVersion = new Uint8Array(expectedEnvelope);
    badVersion[4] = 2;
    await expect(
      openChunkedEnvelope({
        objectDek: dek,
        scopeId: v.scopeId,
        objectId: v.objectId,
        envelope: badVersion,
      }),
    ).rejects.toThrow("version");
  });

  it("encrypts, decrypts, and range-reads across 1 MiB AssetSeal chunks", async () => {
    const objectDek = crypto.getRandomValues(new Uint8Array(32));
    const objectId = "11111111-2222-4333-8444-555555555555";
    const scopeId = "space:space_alpha";
    const blobId = "blob_range_01";

    const plainSize = CLOUD_STATE_CHUNK_PLAIN_BYTES * 2 + 256 * 1024;
    const plain = new Uint8Array(plainSize);
    for (let i = 0; i < plain.byteLength; i++) plain[i] = (i * 31) & 0xff;

    expect(assetSealChunkCount(plainSize)).toBe(3);
    expect(assetSealCipherSize(plainSize)).toBe(plainSize + 3 * 16);

    const cipher = await createAssetSealCipher({
      objectDek,
      objectId,
      scopeId,
      blobId,
    });
    const sealed = await cipher.sealBytes(plain);
    expect(sealed.byteLength).toBe(assetSealCipherSize(plainSize));

    const opened = await cipher.openBytes(sealed);
    expect(Buffer.compare(opened, plain)).toBe(0);

    const rangeStart = CLOUD_STATE_CHUNK_PLAIN_BYTES - 128;
    const rangeEnd = CLOUD_STATE_CHUNK_PLAIN_BYTES + 255;
    const ranged = await cipher.decryptRange(
      rangeStart,
      rangeEnd,
      plainSize,
      async (start, end) => sealed.subarray(start, end + 1),
    );
    expect(
      Buffer.compare(ranged, plain.subarray(rangeStart, rangeEnd + 1)),
    ).toBe(0);

    const emptySealed = await cipher.sealBytes(new Uint8Array(0));
    expect(emptySealed.byteLength).toBe(16);
    expect((await cipher.openBytes(emptySealed)).byteLength).toBe(0);
  });
});
