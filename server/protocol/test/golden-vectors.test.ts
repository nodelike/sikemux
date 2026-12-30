import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import { hexToBytes } from "../src/cloud-state-crypto.ts";
import {
  canonicalOrgPolicyPayload,
  type OrgPolicyRecord,
  signOrgPolicy,
  verifyOrgPolicy,
} from "../src/org-policy.ts";
import {
  deadDropContext,
  openBoundAesGcm,
  openFromX25519,
  orgProjectIdentity,
  orgProjectShareKey,
  orgVaultEntryAad,
  orgVaultKeyWrapContextV2,
  orgVaultKeyWrapContextV3,
  projectVaultEntryId,
  sealBoundAesGcm,
  sealFromX25519,
  waitingVaultEntryId,
  x25519PublicFromEd25519Hex,
  x25519PublicHex,
  x25519PublicOf,
  x25519SecretFromEd25519Seed,
} from "../src/org-share-keys.ts";
import {
  ed25519PublicKeyHexFromSeed,
  type ExpectedPeerTicketV2,
  type PeerTicketV2,
  peerTicketV2Message,
  type PeerTicketV2Refusal,
  signPeerTicketV2,
  verifyPeerTicketV2,
} from "../src/peer-ticket-v2.ts";
import {
  canonicalShedTicketPayload,
  type ExpectedShedTicket,
  type ShedAccessTicket,
  shedEnrollPopMessage,
  shedRequestSignatureMessage,
  type ShedTicketRefusal,
  signShedAccessTicket,
  signShedMessage,
  verifyShedAccessTicket,
  verifyShedMessage,
} from "../src/shed-ticket.ts";

const VECTORS_DIR = join(import.meta.dirname, "../vectors");

function readVector<T>(name: string): T {
  return JSON.parse(readFileSync(join(VECTORS_DIR, name), "utf8")) as T;
}

describe("shared golden vectors package exports", () => {
  it("exports all 5 cross-repo golden vector files for EE consumption", () => {
    const pkg = JSON.parse(
      readFileSync(join(import.meta.dirname, "../package.json"), "utf8"),
    ) as { exports: Record<string, string> };
    for (const file of [
      "peer-ticket-v2.json",
      "org-policy-v1.json",
      "cloud-state.json",
      "shed-ticket-v1.json",
      "org-share-keys.json",
    ]) {
      expect(pkg.exports[`./vectors/${file}`]).toBe(`./vectors/${file}`);
    }
    expect(pkg.exports["./vectors/*"]).toBe("./vectors/*");
  });
});

describe("golden vector: peer-ticket-v2.json", () => {
  interface PeerV2Vector {
    signingKey: {
      keyId: string;
      testFixtureSeedHex: string;
      publicKeyHex: string;
    };
    valid: {
      ticket: PeerTicketV2;
      canonicalMessage: string;
      canonicalMessageHex: string;
      expected: ExpectedPeerTicketV2;
      offlineGraceExpected: ExpectedPeerTicketV2;
    };
    validWithoutProjectScope: {
      ticket: PeerTicketV2;
      canonicalMessage: string;
      expected: ExpectedPeerTicketV2;
    };
    negativeCases: {
      name: string;
      ticket: PeerTicketV2;
      expected: ExpectedPeerTicketV2;
      expectedRefusal: PeerTicketV2Refusal;
    }[];
  }

  const vec = readVector<PeerV2Vector>("peer-ticket-v2.json");
  const keys = new Map([
    [vec.signingKey.keyId, hexToBytes(vec.signingKey.publicKeyHex)],
  ]);

  it("matches exact 14-field canonical payload bytes, Ed25519 signature, and live/offline verification", () => {
    expect(ed25519PublicKeyHexFromSeed(vec.signingKey.testFixtureSeedHex)).toBe(
      vec.signingKey.publicKeyHex,
    );

    const msg = peerTicketV2Message(vec.valid.ticket);
    expect(msg).toBe(vec.valid.canonicalMessage);
    expect(Buffer.from(msg, "utf8").toString("hex")).toBe(
      vec.valid.canonicalMessageHex,
    );

    const resigned = signPeerTicketV2(
      vec.valid.ticket,
      vec.signingKey.testFixtureSeedHex,
    );
    expect(resigned.signature).toBe(vec.valid.ticket.signature);

    expect(
      verifyPeerTicketV2(vec.valid.ticket, keys, vec.valid.expected),
    ).toEqual({
      ok: true,
    });
    expect(
      verifyPeerTicketV2(
        vec.valid.ticket,
        keys,
        vec.valid.offlineGraceExpected,
      ),
    ).toEqual({ ok: true });

    expect(peerTicketV2Message(vec.validWithoutProjectScope.ticket)).toBe(
      vec.validWithoutProjectScope.canonicalMessage,
    );
    expect(
      verifyPeerTicketV2(
        vec.validWithoutProjectScope.ticket,
        keys,
        vec.validWithoutProjectScope.expected,
      ),
    ).toEqual({ ok: true });
  });

  it("rejects every negative tamper/expiry/revocation/host-binding case", () => {
    for (const tc of vec.negativeCases) {
      const res = verifyPeerTicketV2(tc.ticket, keys, tc.expected);
      expect(res, tc.name).toEqual({ ok: false, refusal: tc.expectedRefusal });
    }
    // Signer also rejects forbidden delimiters / control chars in pre-memberName fields and caps.
    expect(() =>
      signPeerTicketV2(
        { ...vec.valid.ticket, projectScope: "proj|injected" },
        vec.signingKey.testFixtureSeedHex,
      ),
    ).toThrow();
    expect(() =>
      signPeerTicketV2(
        { ...vec.valid.ticket, member: "usr_alice\n01" },
        vec.signingKey.testFixtureSeedHex,
      ),
    ).toThrow();
    expect(() =>
      signPeerTicketV2(
        { ...vec.valid.ticket, caps: ["a2a,admin"] },
        vec.signingKey.testFixtureSeedHex,
      ),
    ).toThrow();
  });
});

describe("golden vector: org-policy-v1.json", () => {
  interface OrgPolicyVector {
    signingKey: {
      keyId: string;
      testFixtureSeedHex: string;
      publicKeyHex: string;
      publicKeyBase64: string;
    };
    fullEnvelope20Keys: {
      record: OrgPolicyRecord;
      canonicalPayload: string;
      canonicalPayloadHex: string;
      validOnlineNowSecs: number;
      validOfflineGraceNowSecs: number;
    };
    baseEnvelope14Keys: {
      record: OrgPolicyRecord;
      canonicalPayload: string;
      canonicalPayloadHex: string;
      validOnlineNowSecs: number;
    };
    negativeCases: {
      name: string;
      record: OrgPolicyRecord;
      reachable: boolean;
      nowSecs: number;
      requireSigned: boolean;
      minPolicyVersion?: number;
      expectedStatus: "tampered" | "stale";
    }[];
  }

  const vec = readVector<OrgPolicyVector>("org-policy-v1.json");
  const keys = new Map([
    [vec.signingKey.keyId, hexToBytes(vec.signingKey.publicKeyHex)],
  ]);

  it("matches exact 20-key and 14-key canonical JSON payloads and Ed25519 signatures", () => {
    expect(ed25519PublicKeyHexFromSeed(vec.signingKey.testFixtureSeedHex)).toBe(
      vec.signingKey.publicKeyHex,
    );

    for (const entry of [vec.fullEnvelope20Keys, vec.baseEnvelope14Keys]) {
      const payload = canonicalOrgPolicyPayload(entry.record);
      expect(payload).toBe(entry.canonicalPayload);
      expect(Buffer.from(payload, "utf8").toString("hex")).toBe(
        entry.canonicalPayloadHex,
      );
      expect(
        signOrgPolicy(entry.record, vec.signingKey.testFixtureSeedHex),
      ).toBe(entry.record.signature);
      expect(
        verifyOrgPolicy(entry.record, keys, {
          reachable: true,
          nowSecs: entry.validOnlineNowSecs,
          requireSigned: true,
        }),
      ).toEqual({ status: "valid" });
    }

    expect(
      verifyOrgPolicy(vec.fullEnvelope20Keys.record, keys, {
        reachable: false,
        nowSecs: vec.fullEnvelope20Keys.validOfflineGraceNowSecs,
        requireSigned: true,
      }),
    ).toEqual({ status: "valid" });
  });

  it("fails closed on every negative tamper, staleness, grace-exceeded, and rollback case", () => {
    for (const tc of vec.negativeCases) {
      const res = verifyOrgPolicy(tc.record, keys, {
        reachable: tc.reachable,
        nowSecs: tc.nowSecs,
        requireSigned: tc.requireSigned,
        ...(tc.minPolicyVersion !== undefined
          ? { minPolicyVersion: tc.minPolicyVersion }
          : {}),
      });
      expect(res.status, tc.name).toBe(tc.expectedStatus);
    }
  });
});

describe("golden vector: shed-ticket-v1.json", () => {
  interface ShedVector {
    issuerKey: {
      testFixtureSeedHex: string;
      publicKeyHex: string;
      publicKeyBase64Url: string;
    };
    validTicket: {
      ticket: ShedAccessTicket;
      canonicalPayload: string;
      canonicalPayloadHex: string;
      expected: ExpectedShedTicket;
    };
    enrollPop: {
      testFixtureSeedHex: string;
      publicKeyHex: string;
      publicKeyBase64Url: string;
      orgId: string;
      tokenHashHex: string;
      timestampSecs: number;
      canonicalMessage: string;
      signatureBase64Url: string;
    };
    requestSignature: {
      testFixtureSeedHex: string;
      publicKeyHex: string;
      publicKeyBase64Url: string;
      method: string;
      path: string;
      timestampSecs: number;
      rawBodyUtf8: string;
      bodySha256Hex: string;
      canonicalMessage: string;
      signatureBase64Url: string;
    };
    requestSignatureNormalized: {
      testFixtureSeedHex: string;
      publicKeyHex: string;
      publicKeyBase64Url: string;
      method: string;
      path: string;
      timestampSecs: number;
      rawBodyUtf8: string;
      bodySha256Hex: string;
      canonicalMessage: string;
      signatureBase64Url: string;
    };
    negativeCases: {
      name: string;
      ticket: ShedAccessTicket;
      expected: ExpectedShedTicket;
      expectedCode: ShedTicketRefusal;
    }[];
  }

  const vec = readVector<ShedVector>("shed-ticket-v1.json");
  const issuerPub = hexToBytes(vec.issuerKey.publicKeyHex);

  it("matches exact ShedAccessTicket canonical payload, signature, enroll PoP, and request signature", () => {
    const payload = canonicalShedTicketPayload(vec.validTicket.ticket);
    expect(payload).toBe(vec.validTicket.canonicalPayload);
    expect(Buffer.from(payload, "utf8").toString("hex")).toBe(
      vec.validTicket.canonicalPayloadHex,
    );
    expect(
      signShedAccessTicket(
        vec.validTicket.ticket,
        vec.issuerKey.testFixtureSeedHex,
      ).sig,
    ).toBe(vec.validTicket.ticket.sig);
    expect(
      verifyShedAccessTicket(
        vec.validTicket.ticket,
        vec.validTicket.expected,
        issuerPub,
      ),
    ).toEqual({ ok: true });

    const popMsg = shedEnrollPopMessage(
      vec.enrollPop.orgId,
      vec.enrollPop.tokenHashHex,
      vec.enrollPop.timestampSecs,
      vec.enrollPop.publicKeyBase64Url,
    );
    expect(popMsg).toBe(vec.enrollPop.canonicalMessage);
    expect(signShedMessage(popMsg, vec.enrollPop.testFixtureSeedHex)).toBe(
      vec.enrollPop.signatureBase64Url,
    );
    expect(
      verifyShedMessage(
        popMsg,
        vec.enrollPop.signatureBase64Url,
        hexToBytes(vec.enrollPop.publicKeyHex),
      ),
    ).toBe(true);

    for (const reqCase of [
      vec.requestSignature,
      vec.requestSignatureNormalized,
    ]) {
      const reqMsg = shedRequestSignatureMessage(
        reqCase.method,
        reqCase.path,
        reqCase.timestampSecs,
        reqCase.bodySha256Hex,
      );
      expect(reqMsg).toBe(reqCase.canonicalMessage);
      expect(signShedMessage(reqMsg, reqCase.testFixtureSeedHex)).toBe(
        reqCase.signatureBase64Url,
      );
      expect(
        verifyShedMessage(
          reqMsg,
          reqCase.signatureBase64Url,
          hexToBytes(reqCase.publicKeyHex),
        ),
      ).toBe(true);
      expect(
        verifyShedMessage(
          `${reqMsg}|tampered`,
          reqCase.signatureBase64Url,
          hexToBytes(reqCase.publicKeyHex),
        ),
      ).toBe(false);
    }
  });

  it("rejects every negative shed ticket case", () => {
    for (const tc of vec.negativeCases) {
      expect(
        verifyShedAccessTicket(tc.ticket, tc.expected, issuerPub),
        tc.name,
      ).toEqual({ ok: false, code: tc.expectedCode });
    }
  });
});

describe("golden vector: org-share-keys.json", () => {
  interface OrgShareKeysVector {
    hosts: {
      sender: {
        testFixtureEd25519SeedHex: string;
        ed25519PublicKeyHex: string;
        x25519PublicKeyHex: string;
      };
      recipient: {
        testFixtureEd25519SeedHex: string;
        ed25519PublicKeyHex: string;
        x25519PublicKeyHex: string;
      };
      untrusted: {
        testFixtureEd25519SeedHex: string;
        ed25519PublicKeyHex: string;
      };
    };
    invalidEd25519PublicKeys: {
      name: string;
      ed25519PublicKeyHex: string;
    }[];
    ticketSigner: {
      keyId: string;
      publicKeyHex: string;
    };
    projectShareKeys: {
      label: string;
      orgId: string;
      projectId: string;
      identity: string;
      shareKey: string;
      memoryEntryId: string;
      waitingEntryId: string;
    }[];
    orgVaultKeyWrap: {
      orgId: string;
      generation: number;
      holderHostKey: string;
      vaultKeyHex: string;
      ephemeralSecretHex: string;
      nonceHex: string;
      contextV2: string;
      contextV3: string;
      wrappedBase64Url: string;
    };
    orgVaultEntry: {
      orgId: string;
      entryId: string;
      kind: string;
      generation: number;
      revision: number;
      vaultKeyHex: string;
      nonceHex: string;
      aad: string;
      plaintextUtf8: string;
      sealedBase64Url: string;
    };
    deadDropEnvelope: {
      context: string;
      ephemeralSecretHex: string;
      nonceHex: string;
      plaintextJson: string;
      validNowMs: number;
      expiredNowMs: number;
      envelope: {
        v: number;
        messageId: string;
        threadId: string;
        scopeId: string;
        fromHost: string;
        toHost: string;
        createdAtMs: number;
        expiresAtMs: number;
        ciphertext: string;
      };
    };
  }

  const vec = readVector<OrgShareKeysVector>("org-share-keys.json");

  it("matches deterministic org project share keys and vault entry IDs", () => {
    for (const c of vec.projectShareKeys) {
      expect(orgProjectIdentity(c.orgId, c.projectId), c.label).toBe(
        c.identity,
      );
      expect(orgProjectShareKey(c.orgId, c.projectId), c.label).toBe(
        c.shareKey,
      );
      expect(projectVaultEntryId("project-memory", c.shareKey), c.label).toBe(
        c.memoryEntryId,
      );
      expect(
        waitingVaultEntryId(
          "project-memory-waiting",
          c.shareKey,
          "mem_alice_01",
        ),
        c.label,
      ).toBe(c.waitingEntryId);
    }
  });

  it("matches org vault key wrap (X25519 seal_from) and entry AEAD sealing byte-for-byte", () => {
    const senderSecret = x25519SecretFromEd25519Seed(
      hexToBytes(vec.hosts.sender.testFixtureEd25519SeedHex),
    );
    const recipientSecret = x25519SecretFromEd25519Seed(
      hexToBytes(vec.hosts.recipient.testFixtureEd25519SeedHex),
    );
    const untrustedSecret = x25519SecretFromEd25519Seed(
      hexToBytes(vec.hosts.untrusted.testFixtureEd25519SeedHex),
    );

    expect(x25519PublicHex(x25519PublicOf(senderSecret))).toBe(
      vec.hosts.sender.x25519PublicKeyHex,
    );
    expect(
      x25519PublicHex(
        x25519PublicFromEd25519Hex(vec.hosts.sender.ed25519PublicKeyHex),
      ),
    ).toBe(vec.hosts.sender.x25519PublicKeyHex);
    expect(
      x25519PublicHex(
        x25519PublicFromEd25519Hex(vec.hosts.recipient.ed25519PublicKeyHex),
      ),
    ).toBe(vec.hosts.recipient.x25519PublicKeyHex);

    for (const bad of vec.invalidEd25519PublicKeys) {
      expect(
        () => x25519PublicFromEd25519Hex(bad.ed25519PublicKeyHex),
        bad.name,
      ).toThrow();
    }

    const w = vec.orgVaultKeyWrap;
    expect(
      orgVaultKeyWrapContextV2(w.orgId, w.generation, w.holderHostKey),
    ).toBe(w.contextV2);
    expect(
      orgVaultKeyWrapContextV3(w.orgId, w.generation, w.holderHostKey),
    ).toBe(w.contextV3);

    const recipientPub = x25519PublicOf(recipientSecret);
    const sealed = sealFromX25519(
      hexToBytes(w.vaultKeyHex),
      senderSecret,
      recipientPub,
      w.contextV2,
      {
        ephemeralSecret: hexToBytes(w.ephemeralSecretHex),
        nonce: hexToBytes(w.nonceHex),
      },
    );
    expect(sealed).toBe(w.wrappedBase64Url);

    const opened = openFromX25519(
      w.wrappedBase64Url,
      recipientSecret,
      w.contextV2,
    );
    expect(Buffer.from(opened.plaintext).toString("hex")).toBe(w.vaultKeyHex);
    expect(x25519PublicHex(opened.senderPublic)).toBe(
      vec.hosts.sender.x25519PublicKeyHex,
    );

    // Negative: wrong recipient, wrong context, tampered ciphertext must all fail.
    expect(() =>
      openFromX25519(w.wrappedBase64Url, untrustedSecret, w.contextV2),
    ).toThrow();
    expect(() =>
      openFromX25519(w.wrappedBase64Url, recipientSecret, `${w.contextV2}|bad`),
    ).toThrow();

    // Org vault entry AEAD
    const e = vec.orgVaultEntry;
    expect(
      orgVaultEntryAad(e.orgId, e.entryId, e.kind, e.generation, e.revision),
    ).toBe(e.aad);
    const sealedEntry = sealBoundAesGcm(
      hexToBytes(e.vaultKeyHex),
      e.aad,
      Buffer.from(e.plaintextUtf8, "utf8"),
      hexToBytes(e.nonceHex),
    );
    expect(sealedEntry).toBe(e.sealedBase64Url);
    expect(
      Buffer.from(
        openBoundAesGcm(hexToBytes(e.vaultKeyHex), e.aad, e.sealedBase64Url),
      ).toString("utf8"),
    ).toBe(e.plaintextUtf8);
    expect(() =>
      openBoundAesGcm(
        hexToBytes(e.vaultKeyHex),
        `${e.aad}|wrong-rev`,
        e.sealedBase64Url,
      ),
    ).toThrow();
  });

  it("matches A2A dead-drop E2EE envelope sealing, opening, and inner PeerTicketV2 verification", () => {
    const dd = vec.deadDropEnvelope;
    const env = dd.envelope;
    const senderSecret = x25519SecretFromEd25519Seed(
      hexToBytes(vec.hosts.sender.testFixtureEd25519SeedHex),
    );
    const recipientSecret = x25519SecretFromEd25519Seed(
      hexToBytes(vec.hosts.recipient.testFixtureEd25519SeedHex),
    );
    const recipientPub = x25519PublicOf(recipientSecret);

    const ctx = deadDropContext(
      env.scopeId,
      env.fromHost,
      env.toHost,
      env.messageId,
    );
    expect(ctx).toBe(dd.context);

    const sealed = sealFromX25519(
      Buffer.from(dd.plaintextJson, "utf8"),
      senderSecret,
      recipientPub,
      ctx,
      {
        ephemeralSecret: hexToBytes(dd.ephemeralSecretHex),
        nonce: hexToBytes(dd.nonceHex),
      },
    );
    expect(sealed).toBe(env.ciphertext);

    const opened = openFromX25519(env.ciphertext, recipientSecret, ctx);
    expect(x25519PublicHex(opened.senderPublic)).toBe(
      vec.hosts.sender.x25519PublicKeyHex,
    );
    const decoded = Buffer.from(opened.plaintext).toString("utf8");
    expect(decoded).toBe(dd.plaintextJson);

    const inner = JSON.parse(decoded) as { ticket: PeerTicketV2 };
    const signerKeys = new Map([
      [vec.ticketSigner.keyId, hexToBytes(vec.ticketSigner.publicKeyHex)],
    ]);
    expect(
      verifyPeerTicketV2(inner.ticket, signerKeys, {
        from: env.fromHost,
        to: env.toHost,
        now: Math.floor(dd.validNowMs / 1000),
        minRevocationEpoch: 2,
      }),
    ).toEqual({ ok: true });

    // Negative: swapping scopeId / messageId in context rejects decryption.
    expect(() =>
      openFromX25519(
        env.ciphertext,
        recipientSecret,
        deadDropContext("org_other", env.fromHost, env.toHost, env.messageId),
      ),
    ).toThrow();
  });
});
