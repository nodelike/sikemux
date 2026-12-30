import assert from "node:assert/strict";
import { describe, it } from "node:test";

import vector from "../../protocol/vectors/request-e2ee.json" with { type: "json" };
import { fromBase64Url, toBase64Url } from "../../../shared/share/cipher.ts";
import {
  attachRequestKey,
  parseRequestLink,
  parseRequestToken,
} from "../../../shared/share/link.ts";
import {
  randomRequestId,
  randomRequestKey,
  requestCipher,
  type RequestCipherRole,
} from "../../../shared/share/requestCipher.ts";
import {
  PAGE_KEY_PREFIX,
  restorePageKeyInTarget,
  restoreStashedPageKeyHref,
  stashPageKey,
  type StorageLike,
} from "../src/auth/oidcPayload.ts";

const TOKEN = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8s9T0u1V";
const KEY = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

function memoryStorage(): StorageLike & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
    removeItem: (key) => {
      data.delete(key);
    },
  };
}

describe("parseRequestLink and attachRequestKey", () => {
  it("parses clean /r/<token>#<key> links and trims trailing punctuation", () => {
    assert.deepEqual(
      parseRequestLink(`https://app.sikemux.com/r/${TOKEN}#${KEY}`),
      { token: TOKEN, key: KEY },
    );
    for (const suffix of [".", ",", ")", "]", ">", ").", "%3E"]) {
      assert.deepEqual(
        parseRequestLink(`https://app.sikemux.com/r/${TOKEN}#${KEY}${suffix}`),
        { token: TOKEN, key: KEY },
      );
    }
    assert.equal(
      parseRequestToken(`https://app.sikemux.com/r/${TOKEN}`),
      TOKEN,
    );
    assert.equal(parseRequestLink(`https://app.sikemux.com/r/${TOKEN}`), null);
    assert.equal(
      attachRequestKey(`https://app.sikemux.com/r/${TOKEN}#old`, KEY),
      `https://app.sikemux.com/r/${TOKEN}#${KEY}`,
    );
  });
});

describe("requestCipher cross-language E2EE vector & tamper checks", () => {
  const cipher = requestCipher(vector.rootRequestId, vector.linkKey);

  it("matches deterministic server/protocol/vectors/request-e2ee.json ciphertexts byte-for-byte", async () => {
    const sealedPreview = await cipher.sealPreview(
      vector.preview.plain,
      fromBase64Url(vector.preview.ivBase64Url),
    );
    assert.equal(sealedPreview, vector.preview.sealedBase64Url);
    assert.deepEqual(
      await cipher.openPreview(vector.preview.sealedBase64Url),
      vector.preview.plain,
    );

    const sealedOpening = await cipher.sealOpening(
      vector.opening.plain,
      fromBase64Url(vector.opening.ivBase64Url),
    );
    assert.equal(sealedOpening, vector.opening.sealedBase64Url);
    assert.deepEqual(
      await cipher.openOpening(vector.opening.sealedBase64Url),
      vector.opening.plain,
    );

    const sealedRecipient = await cipher.sealEntry(
      vector.entryId,
      vector.recipientEntry.role as RequestCipherRole,
      vector.recipientEntry.plain,
      fromBase64Url(vector.recipientEntry.ivBase64Url),
    );
    assert.equal(sealedRecipient, vector.recipientEntry.sealedBase64Url);
    assert.deepEqual(
      await cipher.openEntry(
        vector.entryId,
        "recipient",
        vector.recipientEntry.sealedBase64Url,
      ),
      vector.recipientEntry.plain,
    );

    const sealedSender = await cipher.sealEntry(
      vector.entryId,
      vector.senderEntry.role as RequestCipherRole,
      vector.senderEntry.plain,
      fromBase64Url(vector.senderEntry.ivBase64Url),
    );
    assert.equal(sealedSender, vector.senderEntry.sealedBase64Url);
    assert.deepEqual(
      await cipher.openEntry(
        vector.entryId,
        "sender",
        vector.senderEntry.sealedBase64Url,
      ),
      vector.senderEntry.plain,
    );

    const sealedUploadMeta = await cipher.sealUploadMeta(
      vector.uploadId,
      vector.uploadMeta.role as RequestCipherRole,
      vector.uploadMeta.plain,
      fromBase64Url(vector.uploadMeta.ivBase64Url),
    );
    assert.equal(sealedUploadMeta, vector.uploadMeta.sealedBase64Url);
    assert.deepEqual(
      await cipher.openUploadMeta(
        vector.uploadId,
        "recipient",
        vector.uploadMeta.sealedBase64Url,
      ),
      vector.uploadMeta.plain,
    );

    const uploadPlain = fromBase64Url(vector.uploadBytes.plainBase64Url);
    const sealedUploadBytes = await cipher.sealUploadBytes(
      vector.uploadId,
      "recipient",
      uploadPlain,
      fromBase64Url(vector.uploadBytes.ivBase64Url),
    );
    assert.equal(
      toBase64Url(sealedUploadBytes),
      vector.uploadBytes.sealedBase64Url,
    );
    const openedBytes = await cipher.openUploadBytes(
      vector.uploadId,
      "recipient",
      fromBase64Url(vector.uploadBytes.sealedBase64Url),
    );
    assert.ok(openedBytes);
    assert.equal(toBase64Url(openedBytes), vector.uploadBytes.plainBase64Url);

    const sealedStatus = await cipher.sealAgentStatus(
      vector.agentStatus.plain,
      fromBase64Url(vector.agentStatus.ivBase64Url),
    );
    assert.equal(sealedStatus, vector.agentStatus.sealedBase64Url);
    assert.deepEqual(
      await cipher.openAgentStatus(vector.agentStatus.sealedBase64Url),
      vector.agentStatus.plain,
    );
  });

  it("rejects wrong key, cross-thread swap, entryId swap, role swap, and bit-flipped ciphertexts", async () => {
    const otherKeyCipher = requestCipher(
      vector.rootRequestId,
      randomRequestKey(),
    );
    const otherRootCipher = requestCipher(randomRequestId(), vector.linkKey);

    assert.equal(
      await otherKeyCipher.openOpening(vector.opening.sealedBase64Url),
      null,
    );
    assert.equal(
      await otherRootCipher.openOpening(vector.opening.sealedBase64Url),
      null,
    );
    // Role swap: recipient ciphertext opened as sender MUST fail.
    assert.equal(
      await cipher.openEntry(
        vector.entryId,
        "sender",
        vector.recipientEntry.sealedBase64Url,
      ),
      null,
    );
    // Entry ID swap MUST fail.
    assert.equal(
      await cipher.openEntry(
        randomRequestId(),
        "recipient",
        vector.recipientEntry.sealedBase64Url,
      ),
      null,
    );
    // Upload role swap & bit flip MUST fail.
    const rawUploadCipher = fromBase64Url(vector.uploadBytes.sealedBase64Url);
    assert.equal(
      await cipher.openUploadBytes(vector.uploadId, "sender", rawUploadCipher),
      null,
    );
    const flipped = new Uint8Array(rawUploadCipher);
    flipped[flipped.length - 1] = (flipped[flipped.length - 1] ?? 0) ^ 0x01;
    assert.equal(
      await cipher.openUploadBytes(vector.uploadId, "recipient", flipped),
      null,
    );
  });
});

describe("OIDC #key fragment stash for /r/<token>", () => {
  it("stashes and restores /r/<token>#<key> fragments without leaking them in OIDC redirects", () => {
    const storage = memoryStorage();
    const now = 1_700_000_000_000;

    assert.equal(stashPageKey(`/r/${TOKEN}`, `#${KEY}`, storage, now), true);
    assert.ok(storage.data.has(`${PAGE_KEY_PREFIX}r:${TOKEN}`));

    const restored = restorePageKeyInTarget(`/r/${TOKEN}`, storage, now + 500);
    assert.equal(restored, `/r/${TOKEN}#${KEY}`);
    assert.equal(storage.data.size, 0);

    // Also test restoreStashedPageKeyHref for /r/<token>.
    assert.equal(stashPageKey(`/r/${TOKEN}`, `#${KEY}`, storage, now), true);
    const loc = {
      href: `https://app.sikemux.com/r/${TOKEN}`,
      pathname: `/r/${TOKEN}`,
      search: "",
      hash: "",
    };
    const replaced: string[] = [];
    const hist = {
      replaceState: (_d: unknown, _t: string, url?: string | URL | null) => {
        const next = String(url ?? "");
        replaced.push(next);
        const u = new URL(next, loc.href);
        loc.href = u.toString();
        loc.hash = u.hash;
      },
    };
    assert.equal(
      restoreStashedPageKeyHref(loc, hist, storage, now + 500),
      `https://app.sikemux.com/r/${TOKEN}#${KEY}`,
    );
    assert.deepEqual(replaced, [`/r/${TOKEN}#${KEY}`]);
    assert.equal(storage.data.size, 0);
  });
});
