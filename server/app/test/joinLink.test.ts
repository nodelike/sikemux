import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { buildJoinDeepLink, canonicalServerOrigin } from "../src/joinLink.ts";

const TOKEN = "a".repeat(43);

describe("canonicalServerOrigin", () => {
  it("normalizes valid HTTPS and loopback origins", () => {
    assert.equal(
      canonicalServerOrigin("HTTPS://APP.SIKEMUX.SWISHX.COM:443/"),
      "https://app.sikemux.swishx.com",
    );
    assert.equal(
      canonicalServerOrigin("https://api.sikemux.swishx.com:8443/"),
      "https://api.sikemux.swishx.com:8443",
    );
    assert.equal(
      canonicalServerOrigin("http://localhost:8787/"),
      "http://localhost:8787",
    );
    assert.equal(
      canonicalServerOrigin("http://127.0.0.1:80"),
      "http://127.0.0.1",
    );
    assert.equal(
      canonicalServerOrigin("http://[::1]:8787"),
      "http://[::1]:8787",
    );
  });

  it("rejects insecure, credentialed, or non-origin URLs", () => {
    assert.equal(canonicalServerOrigin(""), null);
    assert.equal(canonicalServerOrigin("http://app.sikemux.swishx.com"), null);
    assert.equal(canonicalServerOrigin("javascript:alert(1)"), null);
    assert.equal(canonicalServerOrigin("file:///etc/passwd"), null);
    assert.equal(
      canonicalServerOrigin("https://user:pass@app.sikemux.swishx.com"),
      null,
    );
    assert.equal(
      canonicalServerOrigin("https://app.sikemux.swishx.com/v1"),
      null,
    );
    assert.equal(
      canonicalServerOrigin("https://app.sikemux.swishx.com?foo=bar"),
      null,
    );
    assert.equal(
      canonicalServerOrigin("https://app.sikemux.swishx.com#frag"),
      null,
    );
  });
});

describe("buildJoinDeepLink", () => {
  it("keeps legacy sikemux://join#<token> for Sikemux Cloud", () => {
    assert.equal(
      buildJoinDeepLink(TOKEN, "https://api.sikemux.com"),
      `sikemux://join#${TOKEN}`,
    );
    assert.equal(
      buildJoinDeepLink(TOKEN, "HTTPS://API.SIKEMUX.COM:443/"),
      `sikemux://join#${TOKEN}`,
    );
    assert.equal(buildJoinDeepLink(TOKEN), `sikemux://join#${TOKEN}`);
  });

  it("encodes self-hosted and local server origins in ?server=", () => {
    assert.equal(
      buildJoinDeepLink(TOKEN, "https://app.sikemux.swishx.com/"),
      `sikemux://join?server=${encodeURIComponent("https://app.sikemux.swishx.com")}#${TOKEN}`,
    );
    assert.equal(
      buildJoinDeepLink(TOKEN, "https://api.sikemux.swishx.com:8443"),
      `sikemux://join?server=${encodeURIComponent("https://api.sikemux.swishx.com:8443")}#${TOKEN}`,
    );
    assert.equal(
      buildJoinDeepLink(TOKEN, "http://localhost:8787/"),
      `sikemux://join?server=${encodeURIComponent("http://localhost:8787")}#${TOKEN}`,
    );
  });

  it("drops invalid origins rather than emitting malicious ?server= values", () => {
    assert.equal(
      buildJoinDeepLink(TOKEN, "javascript:alert(1)"),
      `sikemux://join#${TOKEN}`,
    );
    assert.equal(
      buildJoinDeepLink(TOKEN, "http://evil.example"),
      `sikemux://join#${TOKEN}`,
    );
  });
});
