import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  buildOidcAuthorizeUrlWithBase,
  PAGE_KEY_PREFIX,
  PAGE_KEY_TTL_MS,
  parseSafeReturnTo,
  parseTokenPayload,
  resolveCallbackReturnTo,
  restorePageKeyInTarget,
  restoreStashedPageKeyHref,
  stashPageKey,
  takePageKey,
  type StorageLike,
} from "../src/auth/oidcPayload.ts";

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

const reload = async () => {};

const basePayload = {
  accessToken: "jwt-token",
  expiresAt: 1_900_000_000,
  sessionCreatedAt: "2026-12-28T00:00:00.000Z",
  user: {
    id: "usr_123",
    name: "Ada Lovelace",
    email: "ada@example.com",
  },
};

describe("parseTokenPayload", () => {
  it("preserves server-returned relative returnTo paths including invite hashes", () => {
    const parsed = parseTokenPayload(
      { ...basePayload, returnTo: "/orgs/join#invite-secret-token" },
      "microsoft",
      reload,
    );
    assert.ok(parsed);
    assert.equal(parsed.returnTo, "/orgs/join#invite-secret-token");
  });

  it("drops unsafe off-origin or malformed returnTo values", () => {
    for (const bad of [
      "https://evil.example/orgs/join#tok",
      "//evil.example/orgs/join",
      "/\\evil.example",
      "orgs/join#tok",
      "",
      "   ",
      123,
    ]) {
      const parsed = parseTokenPayload(
        { ...basePayload, returnTo: bad },
        "oidc",
        reload,
      );
      assert.ok(parsed);
      assert.equal(parsed.returnTo, null);
    }
  });

  it("returns null returnTo when the server omits it", () => {
    const parsed = parseTokenPayload(basePayload, "okta", reload);
    assert.ok(parsed);
    assert.equal(parsed.returnTo, null);
  });
});

describe("resolveCallbackReturnTo", () => {
  it("prefers callback query returnTo, then exchange payload returnTo, then stored return, then root", () => {
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: "/hosts",
        payloadReturnTo: "/orgs/join#tok",
        storedReturnTo: "/connectors",
      }),
      "/hosts",
    );
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: null,
        payloadReturnTo: "/orgs/join#tok",
        storedReturnTo: "/connectors",
      }),
      "/orgs/join#tok",
    );
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: null,
        payloadReturnTo: null,
        storedReturnTo: "/connectors",
      }),
      "/connectors",
    );
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: null,
        payloadReturnTo: null,
        storedReturnTo: null,
      }),
      "/",
    );
  });

  it("ignores unsafe values and falls through to the next safe candidate", () => {
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: "//evil.example/phish",
        payloadReturnTo: "/orgs/join#tok",
        storedReturnTo: "/hosts",
      }),
      "/orgs/join#tok",
    );
    assert.equal(parseSafeReturnTo("https://evil.example"), null);
  });

  it("reattaches a matching local fragment when the server returns a hash-free returnTo", () => {
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: "/orgs/join",
        payloadReturnTo: null,
        storedReturnTo: "/orgs/join#invite-secret",
      }),
      "/orgs/join#invite-secret",
    );
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: null,
        payloadReturnTo: "/s/AbCdEfGhIjKlMnOpQrStUv",
        storedReturnTo: "/s/AbCdEfGhIjKlMnOpQrStUv#chat-key",
      }),
      "/s/AbCdEfGhIjKlMnOpQrStUv#chat-key",
    );
    assert.equal(
      resolveCallbackReturnTo({
        callbackReturnTo: "/hosts",
        payloadReturnTo: null,
        storedReturnTo: "/orgs/join#invite-secret",
      }),
      "/hosts",
    );
  });
});

describe("buildOidcAuthorizeUrlWithBase", () => {
  const pageId = "AbCdEfGhIjKlMnOpQrStUv";
  const pageKey = "K".repeat(43);

  it("never includes #fragment secrets in the returnTo query parameter", () => {
    const cases = [
      `/p/${pageId}#${pageKey}`,
      `/p/${pageId}?v=2#${pageKey}`,
      `/s/${pageId}#${pageKey}`,
      `/orgs/join#invite-secret-token`,
      `/hosts#section`,
    ];
    for (const rawReturnTo of cases) {
      const built = buildOidcAuthorizeUrlWithBase(
        "https://api.sikemux.swishx.com/v1/auth/oidc/start",
        `https://app.sikemux.swishx.com${rawReturnTo}`,
        { returnTo: rawReturnTo },
      );
      const parsed = new URL(built);
      const sentReturnTo = parsed.searchParams.get("returnTo");
      assert.ok(sentReturnTo, `expected returnTo for ${rawReturnTo}`);
      assert.equal(parsed.hash, "");
      assert.ok(
        !sentReturnTo.includes("#"),
        `returnTo leaked #: ${sentReturnTo}`,
      );
      assert.ok(!built.includes("#"), `authorize URL leaked #: ${built}`);
      assert.ok(!built.includes("%23"), `authorize URL leaked %23: ${built}`);
      assert.ok(
        !built.includes(pageKey),
        `authorize URL leaked E2EE key: ${built}`,
      );
      assert.ok(
        !built.includes("invite-secret-token"),
        `authorize URL leaked invite token: ${built}`,
      );
    }
  });

  it("strips fragments even if a custom sanitizer returns one", () => {
    const built = buildOidcAuthorizeUrlWithBase(
      "/v1/auth/oidc/start",
      "https://app.sikemux.swishx.com/p/abc#secret",
      {
        returnTo: "/p/abc#secret",
        prompt: "login",
        sanitize: (raw) => `${raw}#injected`,
      },
    );
    const parsed = new URL(built);
    assert.equal(parsed.searchParams.get("flow"), "web");
    assert.equal(parsed.searchParams.get("prompt"), "login");
    assert.equal(parsed.searchParams.get("returnTo"), "/p/abc");
    assert.ok(!built.includes("secret"));
    assert.ok(!built.includes("injected"));
  });
});

describe("sessionStorage page key stash & restore", () => {
  const pageId = "AbCdEfGhIjKlMnOpQrStUv";
  const pageKey = "S".repeat(43);

  it("stashes /p/<id> fragment under sikemux.pageKey.<id> and clears it immediately on restore", () => {
    const storage = memoryStorage();
    const now = 1_700_000_000_000;

    assert.equal(stashPageKey("/hosts", `#${pageKey}`, storage, now), false);
    assert.equal(stashPageKey(`/p/${pageId}`, "", storage, now), false);
    assert.equal(stashPageKey(`/p/${pageId}`, "#", storage, now), false);
    assert.equal(storage.data.size, 0);

    assert.equal(
      stashPageKey(`/p/${pageId}`, `#${pageKey}`, storage, now),
      true,
    );
    assert.ok(storage.data.has(`${PAGE_KEY_PREFIX}${pageId}`));

    // Returning via callback target restores #key and clears sessionStorage immediately.
    const restoredTarget = restorePageKeyInTarget(
      `/p/${pageId}`,
      storage,
      now + 1_000,
    );
    assert.equal(restoredTarget, `/p/${pageId}#${pageKey}`);
    assert.equal(storage.data.has(`${PAGE_KEY_PREFIX}${pageId}`), false);
    assert.equal(takePageKey(pageId, storage, now + 1_000), null);
  });

  it("restores stashed fragment into SharedPage location via history.replaceState and is StrictMode-safe", () => {
    const storage = memoryStorage();
    const now = 1_700_000_000_000;
    assert.equal(
      stashPageKey(`/p/${pageId}`, `#${pageKey}`, storage, now),
      true,
    );

    const loc = {
      href: `https://app.sikemux.swishx.com/p/${pageId}`,
      pathname: `/p/${pageId}`,
      search: "",
      hash: "",
    };
    const replaced: string[] = [];
    const hist = {
      replaceState: (
        _data: unknown,
        _unused: string,
        url?: string | URL | null,
      ) => {
        const next = String(url ?? "");
        replaced.push(next);
        const updated = new URL(next, loc.href);
        loc.href = updated.toString();
        loc.pathname = updated.pathname;
        loc.search = updated.search;
        loc.hash = updated.hash;
      },
    };

    const firstHref = restoreStashedPageKeyHref(loc, hist, storage, now + 500);
    assert.equal(
      firstHref,
      `https://app.sikemux.swishx.com/p/${pageId}#${pageKey}`,
    );
    assert.deepEqual(replaced, [`/p/${pageId}#${pageKey}`]);
    assert.equal(storage.data.size, 0);

    // Second render (e.g. React StrictMode) reads the already-restored location.hash cleanly.
    const secondHref = restoreStashedPageKeyHref(loc, hist, storage, now + 600);
    assert.equal(
      secondHref,
      `https://app.sikemux.swishx.com/p/${pageId}#${pageKey}`,
    );
    assert.equal(replaced.length, 1);
  });

  it("drops and clears expired page keys", () => {
    const storage = memoryStorage();
    const now = 1_700_000_000_000;
    assert.equal(
      stashPageKey(`/p/${pageId}`, `#${pageKey}`, storage, now),
      true,
    );
    assert.equal(takePageKey(pageId, storage, now + PAGE_KEY_TTL_MS + 1), null);
    assert.equal(storage.data.size, 0);
  });
});
