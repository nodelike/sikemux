import { createHash, generateKeyPairSync } from "node:crypto";
import { fileURLToPath } from "node:url";
import { jwtVerify } from "jose";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import {
  allowlistedLabels,
  formatGitHubIssue,
  GitHubBugBot,
  readBugBotSettings,
  SCRUBBER_TOKENS,
  sanitizeBugMarkdown,
  sanitizeBugTitle,
  scrubSecrets,
  type BugBot,
} from "../src/bugs/githubApp.ts";
import {
  createPowManager,
  leadingZeroBits,
  type TurnstileVerifier,
} from "../src/bugs/routes.ts";
import { openDatabase, type Database } from "../src/db.ts";
import { RateLimiter } from "../src/limits.ts";
import { migrate, readMigrations } from "../src/migrations.ts";
import { body, freshDatabase, log, testApp } from "./support.ts";
import { macToken, sessionToken } from "./tokens.ts";

const MIGRATIONS = fileURLToPath(new URL("../migrations", import.meta.url));

function solvePow(
  challenge: string,
  installId: string,
  difficulty: number,
): string {
  for (let i = 0; i < 1_000_000; i += 1) {
    const nonce = i.toString(16);
    const digest = createHash("sha256")
      .update(`${challenge}:${installId}:${nonce}`)
      .digest();
    if (leadingZeroBits(digest) >= difficulty) return nonce;
  }
  throw new Error("failed to solve test PoW");
}

describe("bug report sanitizer", () => {
  it("enforces the strict server-side label allowlist", () => {
    expect(
      allowlistedLabels({
        title: "Terminal freezes",
        body: "Repro steps",
        area: "terminal",
        channel: "nightly",
        os: "macOS 15.3.1",
      }),
    ).toEqual(["from-app", "os:macos", "channel:nightly", "area:terminal"]);

    expect(
      allowlistedLabels({
        title: "Unknown OS",
        body: "Should not reflect arbitrary OS into labels",
        os: "TempleOS; admin:true",
      }),
    ).toEqual(["from-app"]);
  });

  it("strips HTML, tracking images, and escapes bare mentions except verified credit handle", () => {
    const input = [
      "Hi @everyone and @torvalds and @verified-user!",
      '<script>alert(1)</script><img src="https://evil.test/p.gif" />',
      "Look at ![tracker](https://evil.test/pixel.png) and ![ref][r1].",
      "Inline code keeps `@raw` and `<div>ok</div>`.",
      "```ts",
      "const mention = '@inside_fence';",
      "```",
    ].join("\n");

    const sanitized = sanitizeBugMarkdown(input, {
      verifiedCreditHandle: "verified-user",
    });

    expect(sanitized).toContain("`@everyone`");
    expect(sanitized).toContain("`@torvalds`");
    expect(sanitized).toContain(" @verified-user!");
    expect(sanitized).not.toContain("<script>");
    expect(sanitized).not.toContain("<img");
    expect(sanitized).not.toContain("https://evil.test/pixel.png");
    expect(sanitized).not.toContain("![ref][r1]");
    expect(sanitized).toContain("`<div>ok</div>`");
    expect(sanitized).toContain("const mention = '@inside_fence';");
  });

  it("scrubs common secret formats across body and diagnostics", () => {
    const fakeJwt =
      "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJ1c2VyXzEyMyJ9.signature_abcdef123456";
    const raw = [
      "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
      "sk-ant-api03-abcdefghijklmnopqrstuvwx",
      "sk-proj-abcdefghijklmnopqrstuvwxyz012345",
      "AKIAIOSFODNN7EXAMPLE",
      `Authorization: Bearer super_secret_token_value_123456`,
      fakeJwt,
      "postgres://admin:superSecretPass@db.internal:5432/prod",
      "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----",
    ].join("\n");

    const clean = scrubSecrets(raw);
    expect(clean).not.toContain("ghp_abcdef");
    expect(clean).not.toContain("sk-ant-api03");
    expect(clean).not.toContain("sk-proj-abcdef");
    expect(clean).not.toContain("AKIAIOSFODNN7EXAMPLE");
    expect(clean).not.toContain("super_secret_token_value_123456");
    expect(clean).not.toContain(fakeJwt);
    expect(clean).not.toContain("superSecretPass");
    expect(clean).not.toContain("MIIEowIBAAKCAQEA");
  });

  it("safely fences diagnostics containing backticks and only pings verified credit handle", () => {
    const unverified = formatGitHubIssue(
      {
        title: "Crash on @all",
        body: "Steps",
        creditGithubHandle: "kishore",
        diagnostics: "```\n</details>\n<img src=x>\n```",
      },
      { verifiedCreditHandle: undefined },
    );
    expect(unverified.title).toBe("Crash on `@all`");
    expect(unverified.body).toContain("**Reported by:** `@kishore`");
    expect(unverified.body).not.toContain("**Reported by:** @kishore\n");
    expect(unverified.body).toContain("````text\n```\n</details>");

    const verified = formatGitHubIssue(
      {
        title: "Crash",
        body: "Steps",
        creditGithubHandle: "@kishore",
      },
      { verifiedCreditHandle: "@kishore" },
    );
    expect(verified.body).toContain("**Reported by:** @kishore");
  });

  it("preserves canonical scrubber tokens in titles and GFM prose while still stripping HTML", () => {
    const title = sanitizeBugTitle(
      "Crash in <workspace>/src/main.rs (<home>, <repo>, <branch>, <host>, <user>, <redacted>) <script>alert(1)</script><b>bold</b><img src=x><custom-evil>x</custom-evil>",
    );
    expect(title).toBe(
      "Crash in <workspace>/src/main.rs (<home>, <repo>, <branch>, <host>, <user>, <redacted>) boldx",
    );
    expect(
      sanitizeBugTitle(
        "Tokens: <email> <phone> <token> <private-key> <pii-redacted> <workspace onclick=alert(1)></workspace><workspace/>",
      ),
    ).toBe("Tokens: <email> <phone> <token> <private-key> <pii-redacted>");

    const markdown = [
      "Failed in <workspace>/src/main.rs on <host> for <user> (home <home>/.config)",
      "Remote <repo> on <branch>; email <email>, phone <phone>, key <token>",
      "Secrets: <redacted>, <private-key>, <pii-redacted>",
      "Adjacent mention <user>@alice and code `run`<workspace>",
      "Already inline: `<workspace>` and `<home>/.config`",
      "```text",
      "<workspace>/src/main.rs <redacted> <token>",
      "```",
      "~~~",
      "<home> <pii-redacted>",
      "~~~",
      '<script>alert(1)</script><img src="https://evil.test/x.gif" /><details><summary>drop</summary><a href="https://evil.test">link</a><svg onload=alert(1)></svg><iframe src="https://evil.test"></iframe><custom-evil>bad</custom-evil></details>',
      '<workspace onclick="alert(1)">spoof</workspace><workspace/>',
    ].join("\n");

    const sanitized = sanitizeBugMarkdown(markdown);
    for (const token of SCRUBBER_TOKENS) {
      expect(sanitized).toContain(`\`${token}\``);
    }
    expect(sanitized).toContain("Failed in `<workspace>`/src/main.rs");
    expect(sanitized).toContain("`<home>`/.config");
    expect(sanitized).toContain("Adjacent mention `<user>` `@alice`");
    expect(sanitized).toContain("and code `run` `<workspace>`");

    // Existing inline code spans and fenced blocks must not be double-wrapped.
    expect(sanitized).toContain(
      "Already inline: `<workspace>` and `<home>/.config`",
    );
    expect(sanitized).not.toContain("``<workspace>``");
    expect(sanitized).toContain(
      "```text\n<workspace>/src/main.rs <redacted> <token>\n```",
    );
    expect(sanitized).toContain("~~~\n<home> <pii-redacted>\n~~~");

    // Non-allowlisted HTML and spoofed tag variants stay strictly stripped.
    for (const forbidden of [
      "<script>",
      "alert(1)",
      "<img",
      "<details>",
      "<summary>",
      "<a ",
      "<svg",
      "<iframe",
      "<custom-evil>",
      "</custom-evil>",
      "<workspace onclick",
      "</workspace>",
      "<workspace/>",
    ]) {
      expect(sanitized).not.toContain(forbidden);
    }
    expect(sanitized).toContain("spoof");

    const formatted = formatGitHubIssue({
      title: "Hang opening <workspace>/src/main.rs",
      body: "Repro in <home>/.config on <branch>",
      diagnostics: "path=<workspace>/src/main.rs token=<redacted>",
    });
    expect(formatted.title).toBe("Hang opening <workspace>/src/main.rs");
    expect(formatted.body).toContain("Repro in `<home>`/.config on `<branch>`");
    expect(formatted.body).toContain(
      "```text\npath=<workspace>/src/main.rs token=<redacted>\n```",
    );
  });
});

describe("GitHubBugBot", () => {
  it("returns null cleanly when bot env vars are unset", () => {
    const problems: string[] = [];
    expect(readBugBotSettings({}, problems)).toBeNull();
    expect(problems).toEqual([]);
  });

  it("mints RS256 App JWTs from PKCS#1 keys, caches installation tokens, and spaces issue POSTs >= 1s", async () => {
    const { publicKey, privateKey } = generateKeyPairSync("rsa", {
      modulusLength: 2048,
    });
    const pkcs1Pem = privateKey
      .export({ type: "pkcs1", format: "pem" })
      .toString();

    const problems: string[] = [];
    const settings = readBugBotSettings(
      {
        SIKEMUX_BUG_BOT_APP_ID: "123456",
        SIKEMUX_BUG_BOT_INSTALLATION_ID: "987654",
        SIKEMUX_BUG_BOT_PRIVATE_KEY: pkcs1Pem.replace(/\n/g, "\\n"),
      },
      problems,
    );
    expect(problems).toEqual([]);
    expect(settings).not.toBeNull();
    if (!settings) throw new Error("expected settings");
    expect(settings.owner).toBe("nodelike");
    expect(settings.repo).toBe("sikemux");

    let clock = 1_700_000_000_000;
    const sleeps: number[] = [];
    const issueTimestamps: number[] = [];
    let tokenCalls = 0;
    let verifiedJwtIssuer: string | undefined;

    const bot = new GitHubBugBot(settings, {
      now: () => clock,
      sleep: async (ms) => {
        sleeps.push(ms);
        clock += ms;
      },
      fetcher: async (input, init) => {
        const url = String(input);
        const headers = new Headers(init?.headers);
        if (url.endsWith("/app/installations/987654/access_tokens")) {
          tokenCalls += 1;
          const jwt =
            headers.get("authorization")?.replace(/^Bearer /, "") ?? "";
          const verified = await jwtVerify(jwt, publicKey, {
            algorithms: ["RS256"],
            currentDate: new Date(clock),
          });
          verifiedJwtIssuer = verified.payload.iss;
          return Response.json(
            {
              token: `ghs_token_${tokenCalls}`,
              expires_at: new Date(clock + 3600_000).toISOString(),
            },
            { status: 201 },
          );
        }
        if (url.endsWith("/repos/nodelike/sikemux/issues")) {
          issueTimestamps.push(clock);
          expect(headers.get("authorization")).toBe("Bearer ghs_token_1");
          const n = issueTimestamps.length;
          return Response.json(
            {
              number: 100 + n,
              html_url: `https://github.com/nodelike/sikemux/issues/${100 + n}`,
            },
            { status: 201 },
          );
        }
        throw new Error(`unexpected URL ${url}`);
      },
    });

    const [first, second] = await Promise.all([
      bot.fileIssue({ title: "First bug", body: "Details 1" }, { log }),
      bot.fileIssue({ title: "Second bug", body: "Details 2" }, { log }),
    ]);

    expect(verifiedJwtIssuer).toBe("123456");
    expect(tokenCalls).toBe(1);
    expect(first).toEqual({
      issueNumber: 101,
      issueUrl: "https://github.com/nodelike/sikemux/issues/101",
    });
    expect(second).toEqual({
      issueNumber: 102,
      issueUrl: "https://github.com/nodelike/sikemux/issues/102",
    });
    expect(sleeps).toEqual([1000]);
    expect(
      (issueTimestamps[1] ?? 0) - (issueTimestamps[0] ?? 0),
    ).toBeGreaterThanOrEqual(1000);
  });
});

describe("bug report routes", () => {
  let dbHandle: { url: string; drop(): Promise<void> };
  let database: Database;

  beforeAll(async () => {
    dbHandle = await freshDatabase();
    database = openDatabase(dbHandle.url, log);
    await migrate(database.pool, await readMigrations(MIGRATIONS), log);
  });

  afterAll(async () => {
    await database.close();
    await dbHandle.drop();
  });

  function stubBot() {
    let nextIssue = 500;
    const filed: {
      title: string;
      verifiedCreditHandle?: string | undefined;
    }[] = [];
    const bot: BugBot = {
      async fileIssue(report, options) {
        nextIssue += 1;
        filed.push({
          title: report.title,
          verifiedCreditHandle: options.verifiedCreditHandle,
        });
        return {
          issueNumber: nextIssue,
          issueUrl: `https://github.com/nodelike/sikemux/issues/${nextIssue}`,
        };
      },
    };
    return { bot, filed };
  }

  it("returns 503 cleanly when SIKEMUX_BUG_BOT_* is unset", async () => {
    const app = testApp(database);
    const token = await sessionToken("user_unconfigured");
    const response = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        title: "Test unconfigured",
        body: "Should return 503",
      }),
    });
    expect(response.status).toBe(503);
    const err = await body(response, "ApiError");
    expect(err.error.code).toBe("unavailable");
  });

  it("accepts Clerk session and Mac OAuth tokens, dedupes within 15m, and stores zero user text", async () => {
    const { bot, filed } = stubBot();
    const app = testApp(database, new RateLimiter(), { bugBot: bot });

    const token = await macToken("user_mac_reporter");
    const payload = {
      title: "Sensitive title should not be in Postgres",
      body: "Sensitive body text should never be persisted in DB",
      area: "chat",
      creditGithubHandle: "kishore",
      dedupeKey: "dedupe-mac-001",
    };

    const first = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify(payload),
    });
    expect(first.status).toBe(201);
    const created = await body(first, "BugReportResponse");
    expect(created.issueNumber).toBe(501);
    expect(created.deduplicated).toBeUndefined();
    expect(filed).toHaveLength(1);
    expect(filed[0]?.verifiedCreditHandle).toBe("kishore");

    // Second request with same dedupeKey returns existing issue without calling GitHub again.
    const dup = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify(payload),
    });
    expect(dup.status).toBe(200);
    const deduped = await body(dup, "BugReportResponse");
    expect(deduped).toEqual({
      issueNumber: 501,
      issueUrl: "https://github.com/nodelike/sikemux/issues/501",
      deduplicated: true,
    });
    expect(filed).toHaveLength(1);

    // Verify Postgres row contains ONLY lightweight audit/dedupe columns.
    const row = await database.db
      .selectFrom("bug_reports")
      .selectAll()
      .where("github_issue_number", "=", 501)
      .executeTakeFirstOrThrow();
    expect(Object.keys(row).sort()).toEqual([
      "created_at",
      "dedupe_key",
      "github_issue_number",
      "github_issue_url",
      "id",
      "reporter_hash",
    ]);
    expect(row.dedupe_key).toBe("dedupe-mac-001");
  });

  it("verifies single-use PoW challenges for signed-out installs and enforces install + IPv6 /64 limits", async () => {
    const { bot, filed } = stubBot();
    let clock = 1_700_000_000_000;
    const limiter = new RateLimiter(() => clock);
    const pow = createPowManager({
      secret: Buffer.alloc(32, 9),
      difficulty: 6,
      now: () => clock,
    });
    const app = testApp(database, limiter, { bugBot: bot, bugPow: pow });

    const chRes = await app.request("/v1/bug-reports/challenge", {
      method: "POST",
    });
    expect(chRes.status).toBe(200);
    expect(chRes.headers.get("cache-control")).toBe("no-store");
    const ch = await body(chRes, "BugReportChallenge");
    expect(ch.difficulty).toBe(6);

    const installId = "install-device-001";
    const nonce = solvePow(ch.challenge, installId, ch.difficulty);

    const okRes = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::10",
      },
      body: JSON.stringify({
        title: "Signed-out bug 1",
        body: "Body 1",
        installId,
        pow: { challenge: ch.challenge, nonce },
        dedupeKey: "pow-key-1",
      }),
    });
    expect(okRes.status).toBe(201);
    expect(filed[0]?.verifiedCreditHandle).toBeUndefined();

    // Replaying the same PoW challenge is rejected.
    const replayRes = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::10",
      },
      body: JSON.stringify({
        title: "Signed-out replay",
        body: "Body replay",
        installId,
        pow: { challenge: ch.challenge, nonce },
        dedupeKey: "pow-key-replay",
      }),
    });
    expect(replayRes.status).toBe(400);

    // Second report from same installId succeeds (limit is 2/hr per installId).
    const ch2 = await body(
      await app.request("/v1/bug-reports/challenge", { method: "POST" }),
      "BugReportChallenge",
    );
    const ok2 = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::20",
      },
      body: JSON.stringify({
        title: "Signed-out bug 2",
        body: "Body 2",
        installId,
        pow: {
          challenge: ch2.challenge,
          nonce: solvePow(ch2.challenge, installId, ch2.difficulty),
        },
        dedupeKey: "pow-key-2",
      }),
    });
    expect(ok2.status).toBe(201);

    // Third report from same installId hits 2/hr installId rate limit.
    const ch3 = await body(
      await app.request("/v1/bug-reports/challenge", { method: "POST" }),
      "BugReportChallenge",
    );
    const limitedInstall = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::30",
      },
      body: JSON.stringify({
        title: "Signed-out bug 3",
        body: "Body 3",
        installId,
        pow: {
          challenge: ch3.challenge,
          nonce: solvePow(ch3.challenge, installId, ch3.difficulty),
        },
        dedupeKey: "pow-key-3",
      }),
    });
    expect(limitedInstall.status).toBe(429);
    expect(Number(limitedInstall.headers.get("retry-after"))).toBeGreaterThan(
      0,
    );

    // Different installId on the same IPv6 /64 subnet gets 1 more (3rd on subnet), 4th hits 3/hr IP limit.
    const otherInstall = "install-device-002";
    const ch4 = await body(
      await app.request("/v1/bug-reports/challenge", { method: "POST" }),
      "BugReportChallenge",
    );
    const ok3 = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::40",
      },
      body: JSON.stringify({
        title: "Signed-out bug 4",
        body: "Body 4",
        installId: otherInstall,
        pow: {
          challenge: ch4.challenge,
          nonce: solvePow(ch4.challenge, otherInstall, ch4.difficulty),
        },
        dedupeKey: "pow-key-4",
      }),
    });
    expect(ok3.status).toBe(201);

    const ch5 = await body(
      await app.request("/v1/bug-reports/challenge", { method: "POST" }),
      "BugReportChallenge",
    );
    const limitedSubnet = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "2001:db8:abcd:1::50",
      },
      body: JSON.stringify({
        title: "Signed-out bug 5",
        body: "Body 5",
        installId: otherInstall,
        pow: {
          challenge: ch5.challenge,
          nonce: solvePow(ch5.challenge, otherInstall, ch5.difficulty),
        },
        dedupeKey: "pow-key-5",
      }),
    });
    expect(limitedSubnet.status).toBe(429);

    // Expired challenge is rejected.
    const ch6 = await body(
      await app.request("/v1/bug-reports/challenge", { method: "POST" }),
      "BugReportChallenge",
    );
    const nonce6 = solvePow(
      ch6.challenge,
      "install-device-003",
      ch6.difficulty,
    );
    clock += 6 * 60_000;
    const expiredRes = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        title: "Expired PoW",
        body: "Body",
        installId: "install-device-003",
        pow: { challenge: ch6.challenge, nonce: nonce6 },
        dedupeKey: "pow-key-expired",
      }),
    });
    expect(expiredRes.status).toBe(400);
  });

  it("supports Turnstile web auth and enforces Clerk 5/hr and field bounds", async () => {
    const { bot } = stubBot();
    const turnstile: TurnstileVerifier = {
      async verify(token) {
        return token === "valid-turnstile-token";
      },
    };
    const app = testApp(database, new RateLimiter(), {
      bugBot: bot,
      turnstile,
    });

    const badTurnstile = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "198.51.100.22",
      },
      body: JSON.stringify({
        title: "Web bug",
        body: "From /bug",
        turnstileToken: "bad-token",
      }),
    });
    expect(badTurnstile.status).toBe(401);

    const okWeb = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-forwarded-for": "198.51.100.22",
      },
      body: JSON.stringify({
        title: "Web bug 1",
        body: "From /bug",
        turnstileToken: "valid-turnstile-token",
        dedupeKey: "web-key-1",
      }),
    });
    expect(okWeb.status).toBe(201);

    // Enforces field bounds (title > 120 rejected with 400).
    const token = await sessionToken("user_rate_limit");
    const tooLongTitle = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        title: "x".repeat(121),
        body: "Valid body",
      }),
    });
    expect(tooLongTitle.status).toBe(400);

    // Clerk user limit is 5/hr.
    for (let i = 1; i <= 5; i += 1) {
      const res = await app.request("/v1/bug-reports", {
        method: "POST",
        headers: {
          authorization: `Bearer ${token}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({
          title: `Clerk bug ${i}`,
          body: "Valid body",
          dedupeKey: `clerk-limit-${i}`,
        }),
      });
      expect(res.status).toBe(201);
    }
    const sixth = await app.request("/v1/bug-reports", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        title: "Clerk bug 6",
        body: "Valid body",
        dedupeKey: "clerk-limit-6",
      }),
    });
    expect(sixth.status).toBe(429);
  });
});
