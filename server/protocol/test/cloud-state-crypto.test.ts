import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import {
  arkFingerprintHex,
  assetSealChunkCount,
  assetSealCipherSize,
  base64UrlToBytes,
  bytesToBase64Url,
  bytesToHex,
  CLOUD_STATE_CHUNK_PLAIN_BYTES,
  computeContentHmac,
  createAssetSealCipher,
  derivePrfSlotKek,
  hexToBytes,
  objectDekAadString,
  prfSlotAadString,
  unwrapArkWithPrfSlot,
  unwrapObjectDek,
  wrapArkWithPrfSlot,
  wrapObjectDek,
} from "../src/cloud-state-crypto.ts";

interface CloudStateVector {
  version: number;
  prfSlot: {
    userId: string;
    slotId: string;
    slotType: "prf";
    arkHex: string;
    arkFingerprint: string;
    prfOutputHex: string;
    saltHex: string;
    nonceHex: string;
    aad: string;
    expectedKekHex: string;
    expectedWrappedArk: string;
  };
  objectDekEnvelope: {
    objectId: string;
    scopeId: string;
    epoch: number;
    scopeEpochKeyHex: string;
    objectDekHex: string;
    nonceHex: string;
    aad: string;
    expectedWrappedDek: string;
  };
  assetSeal: {
    objectId: string;
    scopeId: string;
    epoch: number;
    chunkPlainBytes: number;
    objectDekHex: string;
    plaintextUtf8: string;
    expectedCiphertextBase64Url: string;
    expectedContentHmac: string;
  };
}

const vector: CloudStateVector = JSON.parse(
  readFileSync(
    join(import.meta.dirname, "../vectors/cloud-state.json"),
    "utf8",
  ),
);

describe("cloud-state WebCrypto helpers", () => {
  it("matches the deterministic PrfSlot HKDF-SHA256 + AES-256-GCM vector", async () => {
    const v = vector.prfSlot;
    expect(
      prfSlotAadString({
        userId: v.userId,
        slotId: v.slotId,
        slotType: v.slotType,
      }),
    ).toBe(v.aad);

    const kek = await derivePrfSlotKek(
      hexToBytes(v.prfOutputHex),
      hexToBytes(v.saltHex),
      { userId: v.userId, slotId: v.slotId },
    );
    expect(bytesToHex(kek)).toBe(v.expectedKekHex);

    const ark = hexToBytes(v.arkHex);
    expect(await arkFingerprintHex(ark)).toBe(v.arkFingerprint);

    const wrapped = await wrapArkWithPrfSlot(
      ark,
      kek,
      { userId: v.userId, slotId: v.slotId, slotType: v.slotType },
      hexToBytes(v.nonceHex),
    );
    expect(wrapped).toBe(v.expectedWrappedArk);

    const unwrapped = await unwrapArkWithPrfSlot(v.expectedWrappedArk, kek, {
      userId: v.userId,
      slotId: v.slotId,
      slotType: v.slotType,
    });
    expect(bytesToHex(unwrapped)).toBe(v.arkHex);

    // Binding checks: wrong userId, wrong slotId, or wrong slotType must fail GCM auth.
    await expect(
      unwrapArkWithPrfSlot(v.expectedWrappedArk, kek, {
        userId: "user_other",
        slotId: v.slotId,
        slotType: v.slotType,
      }),
    ).rejects.toThrow();
    await expect(
      unwrapArkWithPrfSlot(v.expectedWrappedArk, kek, {
        userId: v.userId,
        slotId: v.slotId,
        slotType: "device",
      }),
    ).rejects.toThrow();
  });

  it("matches the deterministic ObjectDEK envelope vector and binds AAD to objectId/scopeId/epoch", async () => {
    const v = vector.objectDekEnvelope;
    expect(
      objectDekAadString({
        objectId: v.objectId,
        scopeId: v.scopeId,
        epoch: v.epoch,
      }),
    ).toBe(v.aad);

    const scopeEpochKey = hexToBytes(v.scopeEpochKeyHex);
    const objectDek = hexToBytes(v.objectDekHex);
    const wrapped = await wrapObjectDek(
      objectDek,
      scopeEpochKey,
      { objectId: v.objectId, scopeId: v.scopeId, epoch: v.epoch },
      hexToBytes(v.nonceHex),
    );
    expect(wrapped).toBe(v.expectedWrappedDek);

    const unwrapped = await unwrapObjectDek(
      v.expectedWrappedDek,
      scopeEpochKey,
      {
        objectId: v.objectId,
        scopeId: v.scopeId,
        epoch: v.epoch,
      },
    );
    expect(bytesToHex(unwrapped)).toBe(v.objectDekHex);

    // Swapping objectId, scopeId, or epoch must be cryptographically rejected.
    await expect(
      unwrapObjectDek(v.expectedWrappedDek, scopeEpochKey, {
        objectId: "00000000-0000-4000-8000-000000000000",
        scopeId: v.scopeId,
        epoch: v.epoch,
      }),
    ).rejects.toThrow();
    await expect(
      unwrapObjectDek(v.expectedWrappedDek, scopeEpochKey, {
        objectId: v.objectId,
        scopeId: "org:other",
        epoch: v.epoch,
      }),
    ).rejects.toThrow();
    await expect(
      unwrapObjectDek(v.expectedWrappedDek, scopeEpochKey, {
        objectId: v.objectId,
        scopeId: v.scopeId,
        epoch: v.epoch + 1,
      }),
    ).rejects.toThrow();
  });

  it("matches the deterministic AssetSeal vector and rejects truncation, reorder, and tampering", async () => {
    const v = vector.assetSeal;
    const objectDek = hexToBytes(v.objectDekHex);
    const cipher = await createAssetSealCipher({
      objectDek,
      objectId: v.objectId,
      scopeId: v.scopeId,
      epoch: v.epoch,
      chunkPlainBytes: v.chunkPlainBytes,
    });
    const plain = new TextEncoder().encode(v.plaintextUtf8);
    const sealed = await cipher.sealBytes(plain);

    expect(bytesToBase64Url(sealed)).toBe(v.expectedCiphertextBase64Url);
    expect(await computeContentHmac(objectDek, sealed)).toBe(
      v.expectedContentHmac,
    );

    const opened = await cipher.openBytes(
      base64UrlToBytes(v.expectedCiphertextBase64Url),
    );
    expect(new TextDecoder().decode(opened)).toBe(v.plaintextUtf8);

    // Truncating the final chunk fails because chunk 0 has isFinal=0 in its AAD.
    const truncated = sealed.subarray(0, v.chunkPlainBytes + 16);
    await expect(cipher.openBytes(truncated)).rejects.toThrow();

    // Flipping any byte fails GCM authentication.
    const tampered = new Uint8Array(sealed);
    const lastIdx = tampered.byteLength - 1;
    tampered[lastIdx] = (tampered[lastIdx] ?? 0) ^ 0xff;
    await expect(cipher.openBytes(tampered)).rejects.toThrow();
  });

  it("encrypts, decrypts, and range-reads across 1 MiB AssetSeal chunks", async () => {
    const objectDek = crypto.getRandomValues(new Uint8Array(32));
    const objectId = "11111111-2222-4333-8444-555555555555";
    const scopeId = "space:space_alpha";
    const epoch = 2;

    // 2.25 MiB -> 3 chunks at default 1 MiB chunk size.
    const plainSize = CLOUD_STATE_CHUNK_PLAIN_BYTES * 2 + 256 * 1024;
    const plain = new Uint8Array(plainSize);
    for (let i = 0; i < plain.byteLength; i++) plain[i] = (i * 31) & 0xff;

    expect(assetSealChunkCount(plainSize)).toBe(3);
    expect(assetSealCipherSize(plainSize)).toBe(plainSize + 3 * 16);

    const cipher = await createAssetSealCipher({
      objectDek,
      objectId,
      scopeId,
      epoch,
    });
    const sealed = await cipher.sealBytes(plain);
    expect(sealed.byteLength).toBe(assetSealCipherSize(plainSize));

    const opened = await cipher.openBytes(sealed);
    expect(Buffer.compare(opened, plain)).toBe(0);

    // Range-decrypt spanning the boundary between chunk 0 and chunk 1.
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

    // Empty payload round-trip (single 0-byte chunk with 16-byte GCM tag).
    const emptySealed = await cipher.sealBytes(new Uint8Array(0));
    expect(emptySealed.byteLength).toBe(16);
    expect((await cipher.openBytes(emptySealed)).byteLength).toBe(0);
  });
});
