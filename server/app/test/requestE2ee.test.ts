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
  buildOidcAuthorizeUrlWithBase,
  PAGE_KEY_PREFIX,
  restorePageKeyInTarget,
  restoreStashedPageKeyHref,
  stashPageKey,
  type StorageLike,
} from "../src/auth/oidcPayload.ts";
import {
  isAnonymousSharePath,
  isRequestPath,
  sanitizeReturnPathCore,
} from "../src/returnPath.ts";
import {
  downloadExternalRequestFile,
  ExternalRequestClientError,
} from "../src/share/requestClient.ts";
import { sha256Hex } from "../../../shared/share/cipher.ts";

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

  it("recognizes /r/<token> in isRequestPath, disables Sentry via isAnonymousSharePath, and sanitizes OIDC return paths", () => {
    const deps = {
      appReturn: () => null,
      isAllowedPage: (p: string) => p === "/" || p === "/hosts",
      consent: "/oauth-consent",
      host: "/host",
      join: "/orgs/join",
    };
    const reqPath = `/r/${TOKEN}`;
    assert.equal(isRequestPath(reqPath), true);
    assert.equal(isRequestPath("/r/"), true);
    assert.equal(isRequestPath("/requests"), false);
    assert.equal(isRequestPath("/p/abc"), false);

    assert.equal(isAnonymousSharePath(reqPath), true);
    assert.equal(isAnonymousSharePath("/p/abc"), true);
    assert.equal(isAnonymousSharePath("/s/abc"), true);
    assert.equal(isAnonymousSharePath("/hosts"), false);

    assert.equal(sanitizeReturnPathCore(reqPath, deps), reqPath);
    assert.equal(
      sanitizeReturnPathCore(`${reqPath}?v=1`, deps),
      `${reqPath}?v=1`,
    );
    assert.equal(sanitizeReturnPathCore(`//evil.example${reqPath}`, deps), "/");
    assert.equal(
      sanitizeReturnPathCore(`/\\evil.example${reqPath}`, deps),
      "/",
    );
    assert.equal(
      sanitizeReturnPathCore(`https://evil.example${reqPath}`, deps),
      "/",
    );

    // OIDC authorize URL preserves /r/<token> while stripping #key.
    const built = buildOidcAuthorizeUrlWithBase(
      "https://api.sikemux.com/v1/auth/oidc/start",
      `https://app.sikemux.com${reqPath}#${KEY}`,
      {
        returnTo: `${reqPath}#${KEY}`,
        sanitize: (raw) => sanitizeReturnPathCore(raw, deps),
      },
    );
    const parsed = new URL(built);
    assert.equal(parsed.searchParams.get("returnTo"), reqPath);
    assert.ok(!built.includes(KEY));
  });
});

describe("downloadExternalRequestFile size cap and SHA-256 verification", () => {
  it("enforces bounded download size and verifies SHA-256 for both unencrypted and encrypted files", async () => {
    const rootId = randomRequestId();
    const uploadId = randomRequestId();
    const plain = new TextEncoder().encode("verified attachment payload");
    const plainSha = await sha256Hex(plain);

    const mockFetch =
      (bytes: Uint8Array, headers?: Record<string, string>): typeof fetch =>
      async () =>
        new Response(new Uint8Array(bytes), {
          status: 200,
          headers,
        });

    // 1. Valid unencrypted download passes SHA-256 check.
    const okPlain = await downloadExternalRequestFile(
      "https://api.sikemux.test",
      { token: TOKEN, key: null },
      rootId,
      {
        id: uploadId,
        authorRole: "sender",
        encrypted: false,
        sha256: plainSha,
        filename: "report.txt",
        contentType: "text/plain",
      },
      { fetchImpl: mockFetch(plain) },
    );
    assert.equal(
      new TextDecoder().decode(okPlain.bytes),
      "verified attachment payload",
    );

    // 2. Tampered unencrypted download is rejected on SHA-256 mismatch.
    await assert.rejects(
      () =>
        downloadExternalRequestFile(
          "https://api.sikemux.test",
          { token: TOKEN, key: null },
          rootId,
          {
            id: uploadId,
            authorRole: "sender",
            encrypted: false,
            sha256: plainSha,
            filename: "report.txt",
            contentType: "text/plain",
          },
          {
            fetchImpl: mockFetch(new TextEncoder().encode("tampered payload")),
          },
        ),
      (err: unknown) =>
        err instanceof ExternalRequestClientError && err.status === 400,
    );

    // 3. Oversized download is rejected (both via Content-Length and streaming cap).
    await assert.rejects(
      () =>
        downloadExternalRequestFile(
          "https://api.sikemux.test",
          { token: TOKEN, key: null },
          rootId,
          {
            id: uploadId,
            authorRole: "sender",
            encrypted: false,
            sha256: plainSha,
            filename: "report.txt",
            contentType: "text/plain",
          },
          { fetchImpl: mockFetch(plain), maxBytes: 8 },
        ),
      (err: unknown) =>
        err instanceof ExternalRequestClientError &&
        err.status === 413 &&
        err.code === "payload_too_large",
    );

    // 4. Encrypted download rejects wire cipherSha256 mismatch as well as plaintext sha256 mismatch.
    const cipher = requestCipher(rootId, KEY);
    const cipherBytes = await cipher.sealUploadBytes(
      uploadId,
      "recipient",
      plain,
    );
    const cipherSha = await sha256Hex(cipherBytes);
    await assert.rejects(
      () =>
        downloadExternalRequestFile(
          "https://api.sikemux.test",
          { token: TOKEN, key: KEY },
          rootId,
          {
            id: uploadId,
            authorRole: "recipient",
            encrypted: true,
            sha256: plainSha,
            cipherSha256: "0".repeat(64),
            filename: "secret.txt",
            contentType: "text/plain",
          },
          { fetchImpl: mockFetch(cipherBytes) },
        ),
      (err: unknown) =>
        err instanceof ExternalRequestClientError && err.status === 400,
    );
    const okEnc = await downloadExternalRequestFile(
      "https://api.sikemux.test",
      { token: TOKEN, key: KEY },
      rootId,
      {
        id: uploadId,
        authorRole: "recipient",
        encrypted: true,
        sha256: plainSha,
        cipherSha256: cipherSha,
        filename: "secret.txt",
        contentType: "text/plain",
      },
      { fetchImpl: mockFetch(cipherBytes) },
    );
    assert.equal(
      new TextDecoder().decode(okEnc.bytes),
      "verified attachment payload",
    );
  });
});
