import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const CADDYFILE = readFileSync(
  new URL("../../deploy/sikemux.caddy", import.meta.url),
  "utf8",
);

const MiB = 1024 * 1024;
const SEALED_BYTES = 87_400 + 256;
const WRAP_BYTES = 256 + 128;
const VOUCH_BYTES = 180_000 + 512;

interface BodyRule {
  matcher: string;
  expr: string;
  maxBytes: number;
}

function parseSize(raw: string): number {
  const match = /^(\d+)(KiB|MiB|GiB|B)$/.exec(raw);
  if (!match) throw new Error(`Unsupported Caddy size: ${raw}`);
  const value = Number(match[1]);
  const unit = match[2];
  if (unit === "B") return value;
  if (unit === "KiB") return value * 1024;
  if (unit === "MiB") return value * MiB;
  return value * 1024 * MiB;
}

function parseApiBodyRules(source: string): BodyRule[] {
  const apiStart = source.indexOf("api.sikemux.com {");
  const appStart = source.indexOf("app.sikemux.com {");
  expect(apiStart).toBeGreaterThanOrEqual(0);
  expect(appStart).toBeGreaterThan(apiStart);
  const block = source.slice(apiStart, appStart);

  const matchers = new Map<string, string>();
  for (const [, name, expr] of block.matchAll(/^\t(@\w+)\s+`([^`]+)`/gm)) {
    if (name && expr) matchers.set(name, expr);
  }

  const rules: BodyRule[] = [];
  for (const [, matcher, size] of block.matchAll(
    /^\trequest_body\s+(@\w+)\s*\{\s*max_size\s+(\S+)\s*\}/gm,
  )) {
    if (!matcher || !size) continue;
    const expr = matchers.get(matcher);
    if (!expr) throw new Error(`Missing expression matcher ${matcher}`);
    rules.push({ matcher, expr, maxBytes: parseSize(size) });
  }
  return rules;
}

function pathMatches(pattern: string, path: string): boolean {
  const escaped = pattern
    .replace(/[.+?^${}()|[\]\\]/g, "\\$&")
    .replace(/\*/g, ".*");
  return new RegExp(`^${escaped}$`).test(path);
}

/** Evaluates Caddy's `method(...)` and `path(...)` CEL expressions used in api.sikemux.com. */
function evalCel(expr: string, method: string, path: string): boolean {
  const js = expr
    .replace(
      /method\(([^)]+)\)/g,
      (_, args: string) => `[${args}].includes(${JSON.stringify(method)})`,
    )
    .replace(
      /path\(([^)]+)\)/g,
      (_, args: string) =>
        `[${args}].some((pattern) => pathMatches(pattern, ${JSON.stringify(path)}))`,
    );
  const evaluate = new Function("pathMatches", `return Boolean(${js});`) as (
    matcher: typeof pathMatches,
  ) => boolean;
  return evaluate(pathMatches);
}

describe("sikemux.caddy api.sikemux.com request_body limits", () => {
  const rules = parseApiBodyRules(CADDYFILE);

  function effectiveLimits(method: string, path: string): BodyRule[] {
    return rules.filter((rule) => evalCel(rule.expr, method, path));
  }

  it("exempts vault rotations, keys, and vouches from @small_body and covers Hono route caps", () => {
    const orgId = "00000000-0000-0000-0000-000000000001";
    const cases: Array<{ method: string; path: string; honoMaxBytes: number }> =
      [
        {
          method: "POST",
          path: "/v1/vault/rotate",
          honoMaxBytes: 552 * SEALED_BYTES,
        },
        {
          method: "POST",
          path: `/v1/orgs/${orgId}/vault/rotate`,
          honoMaxBytes: 501 * WRAP_BYTES + 501 * SEALED_BYTES + 8 * VOUCH_BYTES,
        },
        {
          method: "PUT",
          path: "/v1/vault/keys",
          honoMaxBytes: 51 * SEALED_BYTES,
        },
        {
          method: "PUT",
          path: `/v1/orgs/${orgId}/vault/keys`,
          honoMaxBytes: 501 * WRAP_BYTES + 8 * VOUCH_BYTES,
        },
        {
          method: "PUT",
          path: `/v1/orgs/${orgId}/vault/vouches`,
          honoMaxBytes: 16 * VOUCH_BYTES,
        },
        {
          method: "POST",
          path: "/v1/stash",
          honoMaxBytes: 25 * MiB,
        },
        {
          method: "PUT",
          path: "/v1/pages/abcdefghijklmnopqrstuv",
          honoMaxBytes: 25 * MiB,
        },
        {
          method: "PUT",
          path: `/v1/mods/${"a".repeat(32)}/files/${"b".repeat(64)}`,
          honoMaxBytes: 25 * MiB + 64,
        },
        {
          method: "POST",
          path: "/v1/mods/documents",
          honoMaxBytes: 4 * MiB,
        },
        {
          method: "POST",
          path: "/v1/requests/somecapabilitytoken1234567890/respond",
          honoMaxBytes: 16 * MiB,
        },
      ];

    for (const { method, path, honoMaxBytes } of cases) {
      const matched = effectiveLimits(method, path);
      expect(
        matched.map((r) => r.matcher),
        `${method} ${path} must match exactly one request_body rule and not @small_body`,
      ).toHaveLength(1);
      const [rule] = matched;
      expect(rule?.matcher).not.toBe("@small_body");
      expect(rule?.maxBytes).toBeGreaterThanOrEqual(honoMaxBytes);
    }
  });

  it("still caps standard small routes at 1 MiB", () => {
    const orgId = "00000000-0000-0000-0000-000000000001";
    for (const [method, path] of [
      ["POST", "/v1/vault"],
      ["PUT", `/v1/orgs/${orgId}/logo`],
      ["POST", `/v1/orgs/${orgId}/vault/remake`],
      ["POST", "/v1/devices"],
    ] as const) {
      const matched = effectiveLimits(method, path);
      expect(matched.map((r) => r.matcher)).toEqual(["@small_body"]);
      expect(matched[0]?.maxBytes).toBe(1 * MiB);
    }
  });
});

describe("sikemux.caddy api.sikemux.com access log redaction", () => {
  function parseUriFilter(source: string): {
    regex: RegExp;
    replacement: string;
  } {
    const apiStart = source.indexOf("api.sikemux.com {");
    const appStart = source.indexOf("app.sikemux.com {");
    const block = source.slice(apiStart, appStart);
    const match = /^\t+request>uri\s+regexp\s+(\S+)\s+(\S+)$/m.exec(block);
    if (!match?.[1] || !match[2]) {
      throw new Error("Missing request>uri regexp filter in api.sikemux.com");
    }
    return {
      regex: new RegExp(match[1]),
      replacement: match[2].replace(/\$\{(\d+)\}/g, "$$$1"),
    };
  }

  it("redacts webhook tokens, webhook queries, OAuth callback queries, and share/page slugs", () => {
    const { regex, replacement } = parseUriFilter(CADDYFILE);
    const redact = (uri: string) => uri.replace(regex, replacement);

    expect(redact("/v1/hooks/hookid123/supersecret64hextoken")).toBe(
      "/v1/hooks/hookid123/-",
    );
    expect(
      redact("/v1/hooks/hookid123/supersecret64hextoken?token=leak&x=1"),
    ).toBe("/v1/hooks/hookid123/-");
    expect(redact("/v1/pages/slug123")).toBe("/v1/pages/-");
    expect(redact("/v1/pages/slug123/assets/pic.png")).toBe(
      "/v1/pages/-/assets/pic.png",
    );
    expect(redact("/v1/shares/share123")).toBe("/v1/shares/-");
    expect(redact("/v1/requests/secretToken123")).toBe("/v1/requests/-");
    expect(redact("/v1/requests/secretToken123/respond")).toBe(
      "/v1/requests/-/respond",
    );
    expect(
      redact(
        "/v1/oauth/broker/figma/callback?code=auth_code&state=smx1.54321.csrf",
      ),
    ).toBe("/v1/oauth/broker/figma/callback?-");

    expect(redact("/v1/hooks")).toBe("/v1/hooks");
    expect(redact("/v1/hooks/hookid123")).toBe("/v1/hooks/hookid123");
    expect(redact("/v1/oauth/broker/figma/config")).toBe(
      "/v1/oauth/broker/figma/config",
    );
  });
});

describe("sikemux.caddy app.sikemux.com access log redaction", () => {
  function parseAppUriFilter(source: string): {
    regex: RegExp;
    replacement: string;
  } {
    const appStart = source.indexOf("app.sikemux.com {");
    const updatesStart = source.indexOf("updates.sikemux.com {");
    expect(appStart).toBeGreaterThanOrEqual(0);
    expect(updatesStart).toBeGreaterThan(appStart);
    const block = source.slice(appStart, updatesStart);
    const match = /^\t+request>uri\s+regexp\s+(\S+)\s+(\S+)$/m.exec(block);
    if (!match?.[1] || !match[2]) {
      throw new Error("Missing request>uri regexp filter in app.sikemux.com");
    }
    return {
      regex: new RegExp(match[1]),
      replacement: match[2].replace(/\$\{(\d+)\}/g, "$$$1"),
    };
  }

  it("redacts /s/, /p/, and /r/ capability tokens while leaving normal app routes intact", () => {
    const { regex, replacement } = parseAppUriFilter(CADDYFILE);
    const redact = (uri: string) => uri.replace(regex, replacement);

    expect(redact("/s/shareToken123")).toBe("/s/-");
    expect(redact("/p/pageSlug456")).toBe("/p/-");
    expect(redact("/r/magicRequestToken789")).toBe("/r/-");
    expect(redact("/r/magicRequestToken789?ref=email")).toBe("/r/-?ref=email");
    expect(redact("/settings")).toBe("/settings");
  });
});

describe("sikemux.caddy app.sikemux.com Content-Security-Policy", () => {
  function parseAppCspDirectives(
    matcher: "@app" | "@page",
  ): Map<string, string[]> {
    const appStart = CADDYFILE.indexOf("app.sikemux.com {");
    const updatesStart = CADDYFILE.indexOf("updates.sikemux.com {");
    const block = CADDYFILE.slice(appStart, updatesStart);
    const pattern = new RegExp(
      `^\\theader\\s+${matcher}\\s+Content-Security-Policy\\s+"([^"]+)"$`,
      "m",
    );
    const match = pattern.exec(block);
    if (!match?.[1]) {
      throw new Error(`Missing ${matcher} Content-Security-Policy header`);
    }
    const directives = new Map<string, string[]>();
    for (const part of match[1].split(";")) {
      const tokens = part.trim().split(/\s+/).filter(Boolean);
      const [name, ...sources] = tokens;
      if (name) directives.set(name, sources);
    }
    return directives;
  }

  it("allows HTTPS GitHub App manifest form submissions on @app without weakening other directives", () => {
    const appCsp = parseAppCspDirectives("@app");
    expect(appCsp.get("form-action")).toEqual([
      "'self'",
      "https:",
      "http://127.0.0.1:*",
    ]);
    expect(appCsp.get("script-src")).not.toContain("'unsafe-inline'");
    expect(appCsp.get("script-src")).not.toContain("https:");
    expect(appCsp.get("connect-src")).not.toContain("https:");
    expect(appCsp.get("object-src")).toEqual(["'none'"]);
    expect(appCsp.get("frame-ancestors")).toEqual(["'none'"]);
    expect(appCsp.get("base-uri")).toEqual(["'self'"]);
  });

  it("keeps /p/* shared artifact pages locked to self and Clerk form-action", () => {
    const pageCsp = parseAppCspDirectives("@page");
    expect(pageCsp.get("form-action")).toEqual([
      "'self'",
      "https://clerk.sikemux.com",
    ]);
  });
});
