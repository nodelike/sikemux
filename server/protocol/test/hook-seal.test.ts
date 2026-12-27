import { describe, expect, it } from "vitest";

import {
  HOOK_SEAL_V1_VERSION,
  HOOK_SEAL_V2_VERSION,
  encodeHookSealPubkey,
  generateHookSealKeyPair,
  openHookPayload,
  parseHookSealPubkey,
  sealHookPayload,
  supportsNodeMlKem768,
} from "../src/hook-seal.ts";
import { base64UrlToBytes } from "../src/cloud-state-crypto.ts";
import vector from "../vectors/hook-seal.json" with { type: "json" };

describe("hook-seal edge sealed-box", () => {
  it("matches the cross-language v1 vector byte-for-byte", () => {
    const recipientSec = Buffer.from(vector.recipientX25519SecretHex, "hex");
    const ephSec = Buffer.from(vector.ephemeralX25519SecretHex, "hex");
    const nonce = Buffer.from(vector.nonceHex, "hex");
    const recipientPub = parseHookSealPubkey(
      vector.recipientPublicB64Url,
    ).x25519;
    const ctx = {
      hookId: vector.hookId,
      scopeId: vector.scopeId,
      sealPubkeyId: vector.sealPubkeyId,
    };

    const sealed = sealHookPayload(
      Buffer.from(vector.plaintextUtf8, "utf8"),
      vector.recipientPublicB64Url,
      ctx,
      { ephemeralSecret: ephSec, nonce, forceV1: true },
    );
    expect(sealed).toBe(vector.sealedV1);

    const opened = openHookPayload(
      vector.sealedV1,
      {
        x25519Public: recipientPub,
        x25519Secret: recipientSec,
        pqPublic: null,
        pqPrivateKey: null,
      },
      ctx,
    );
    expect(opened.toString("utf8")).toBe(vector.plaintextUtf8);
  });

  it("round-trips both v1 (X25519) and v2 (hybrid ML-KEM-768 when available) and rejects tampering", () => {
    const kp = generateHookSealKeyPair({ includePq: true });
    const ctx = {
      hookId: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      scopeId: "project:demo",
      sealPubkeyId: kp.pubkeyId,
    };
    const plain = Buffer.from(
      JSON.stringify({ secret: "must-not-leak" }),
      "utf8",
    );

    const sealedV1 = sealHookPayload(plain, kp.encodedPublic, ctx, {
      forceV1: true,
    });
    expect(base64UrlToBytes(sealedV1)[0]).toBe(HOOK_SEAL_V1_VERSION);
    expect(openHookPayload(sealedV1, kp, ctx).equals(plain)).toBe(true);
    expect(sealedV1).not.toContain("must-not-leak");

    const sealedAuto = sealHookPayload(plain, kp.encodedPublic, ctx);
    if (supportsNodeMlKem768() && kp.pqPublic) {
      expect(base64UrlToBytes(sealedAuto)[0]).toBe(HOOK_SEAL_V2_VERSION);
    } else {
      expect(base64UrlToBytes(sealedAuto)[0]).toBe(HOOK_SEAL_V1_VERSION);
    }
    expect(openHookPayload(sealedAuto, kp, ctx).equals(plain)).toBe(true);

    // Wrong scope / hook / pubkeyId context must fail.
    expect(() =>
      openHookPayload(sealedAuto, kp, { ...ctx, scopeId: "project:other" }),
    ).toThrow();
    expect(() =>
      openHookPayload(sealedAuto, kp, {
        ...ctx,
        hookId: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      }),
    ).toThrow();

    // Low-order X25519 public key must be rejected.
    const zeroPub = encodeHookSealPubkey(Buffer.alloc(32, 0));
    expect(() => parseHookSealPubkey(zeroPub)).toThrow();
  });
});
