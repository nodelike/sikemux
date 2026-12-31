import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { buildPreviews, normalizeAppOrigin } from "../previews.ts";

describe("previews appOrigin parameterization", () => {
  it("defaults to https://app.sikemux.com when unset or malformed", () => {
    assert.equal(normalizeAppOrigin(undefined), "https://app.sikemux.com");
    assert.equal(normalizeAppOrigin(""), "https://app.sikemux.com");
    assert.equal(
      normalizeAppOrigin("ftp://bad.example"),
      "https://app.sikemux.com",
    );
    assert.equal(normalizeAppOrigin("not-a-url"), "https://app.sikemux.com");

    const defaults = buildPreviews();
    assert.equal(defaults["index.html"]?.url, "https://app.sikemux.com/");
    assert.equal(
      defaults["shared-artifact.html"]?.picture.src,
      "https://app.sikemux.com/apple-touch-icon.png",
    );
    assert.equal(
      defaults["titled-artifact.html"]?.picture.src,
      "https://app.sikemux.com/p/__ID__/preview.png",
    );
  });

  it("rewrites app preview URLs to the configured origin while preserving marketing og image", () => {
    const custom = buildPreviews("https://sikemux.acme.example/");
    assert.equal(custom["index.html"]?.url, "https://sikemux.acme.example/");
    assert.equal(
      custom["index.html"]?.picture.src,
      "https://sikemux.com/og.jpg",
    );
    assert.equal(
      custom["shared-artifact.html"]?.picture.src,
      "https://sikemux.acme.example/apple-touch-icon.png",
    );
    assert.equal(
      custom["titled-artifact.html"]?.picture.src,
      "https://sikemux.acme.example/p/__ID__/preview.png",
    );
    assert.equal(
      custom["shared-chat.html"]?.picture.src,
      "https://sikemux.acme.example/apple-touch-icon.png",
    );
    assert.equal(
      custom["shared-request.html"]?.picture.src,
      "https://sikemux.acme.example/apple-touch-icon.png",
    );
  });
});
