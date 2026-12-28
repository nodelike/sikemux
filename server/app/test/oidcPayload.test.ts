import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  parseSafeReturnTo,
  parseTokenPayload,
  resolveCallbackReturnTo,
} from "../src/auth/oidcPayload.ts";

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
});
