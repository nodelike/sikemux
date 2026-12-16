import { describe, expect, it } from "vitest";

import { redactLogPath } from "../src/http.ts";
import { addressOf } from "../src/limits.ts";

describe("X-Forwarded-For right-to-left parsing", () => {
  it("ignores spoofed leftmost addresses when TRUSTED_PROXY_HOPS is 1", () => {
    expect(addressOf("1.2.3.4, 203.0.113.9", "127.0.0.1", 1)).toBe(
      "203.0.113.9",
    );
    expect(addressOf(["1.2.3.4", "5.6.7.8, 203.0.113.9"], "127.0.0.1", 1)).toBe(
      "203.0.113.9",
    );
    expect(addressOf("203.0.113.9", "127.0.0.1", 1)).toBe("203.0.113.9");
  });

  it("walks back TRUSTED_PROXY_HOPS proxies for multi-proxy chains (e.g. Cloudflare + Caddy)", () => {
    expect(addressOf("1.2.3.4, 203.0.113.9, 172.64.0.10", "127.0.0.1", 2)).toBe(
      "203.0.113.9",
    );
    expect(addressOf("203.0.113.9, 172.64.0.10", "127.0.0.1", 2)).toBe(
      "203.0.113.9",
    );
    expect(addressOf("203.0.113.9", "127.0.0.1", 2)).toBe("203.0.113.9");
  });

  it("ignores X-Forwarded-For completely when TRUSTED_PROXY_HOPS is 0", () => {
    expect(addressOf("1.2.3.4, 203.0.113.9", "198.51.100.4", 0)).toBe(
      "198.51.100.4",
    );
    expect(addressOf("1.2.3.4", undefined, 0)).toBe("local");
  });
});

describe("API request log path redaction", () => {
  it("redacts webhook secret tokens and share/page slugs while leaving management routes readable", () => {
    expect(redactLogPath("/v1/hooks/hookid123/secret64hex")).toBe(
      "/v1/hooks/hookid123/-",
    );
    expect(redactLogPath("/v1/pages/slug123/assets/pic.png")).toBe(
      "/v1/pages/-/assets/pic.png",
    );
    expect(redactLogPath("/v1/shares/share123")).toBe("/v1/shares/-");
    expect(redactLogPath("/v1/hooks")).toBe("/v1/hooks");
    expect(redactLogPath("/v1/hooks/hookid123")).toBe("/v1/hooks/hookid123");
  });
});
