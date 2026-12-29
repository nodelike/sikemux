import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { parsePageLink, parseShareLink } from "../../../shared/share/link.ts";

const ID = "q3Jx0vT9bW2kLmN8pQrS1A";
const KEY = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8s9T0u1V";

describe("parsePageLink", () => {
  it("parses a clean /p/<id>#<key> link", () => {
    assert.deepEqual(parsePageLink(`https://app.sikemux.com/p/${ID}#${KEY}`), {
      id: ID,
      key: KEY,
    });
  });

  it("trims trailing auto-linker punctuation from the fragment key", () => {
    for (const suffix of [
      ".",
      ",",
      ")",
      "]",
      ">",
      ";",
      ":",
      "!",
      "?",
      ").",
      "],",
      ">.",
      "%3E",
      "%5D",
    ]) {
      assert.deepEqual(
        parsePageLink(`https://app.sikemux.com/p/${ID}#${KEY}${suffix}`),
        { id: ID, key: KEY },
        `failed to trim suffix ${JSON.stringify(suffix)}`,
      );
    }
  });

  it("rejects malformed keys and punctuation embedded inside the key", () => {
    assert.equal(
      parsePageLink(
        `https://app.sikemux.com/p/${ID}#${KEY.slice(0, 20)}.${KEY.slice(21)}`,
      ),
      null,
    );
    assert.equal(
      parsePageLink(`https://app.sikemux.com/p/${ID}#${KEY.slice(0, 42)}.`),
      null,
    );
    assert.equal(
      parsePageLink(`https://app.sikemux.com/p/${ID}#${KEY}extra`),
      null,
    );
    assert.equal(
      parsePageLink(`https://app.sikemux.com/s/${ID}#${KEY}.`),
      null,
    );
  });

  it("keeps parseShareLink strict without punctuation trimming", () => {
    assert.deepEqual(parseShareLink(`https://app.sikemux.com/s/${ID}#${KEY}`), {
      id: ID,
      key: KEY,
    });
    assert.equal(
      parseShareLink(`https://app.sikemux.com/s/${ID}#${KEY}.`),
      null,
    );
  });
});
