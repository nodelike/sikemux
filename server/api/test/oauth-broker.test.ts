import { describe, expect, it } from "vitest";

import {
  createOauthBroker,
  readOauthBroker,
} from "../src/oauth-broker/providers.ts";
import { body, testApp, unreachableDatabase } from "./support.ts";

describe("stateless OAuth broker", () => {
  it("answers 503 with an actionable message when a provider is not configured", async () => {
    const app = testApp(unreachableDatabase());
    const response = await app.request("/v1/oauth/broker/figma/config");
    expect(response.status).toBe(503);
    const err = await body(response, "ApiError");
    expect(err.error.code).toBe("unavailable");
    expect(err.error.message).toContain("OAUTH_BROKER_FIGMA_CLIENT_ID");
  });

  it("answers 404 for unknown providers", async () => {
    const app = testApp(unreachableDatabase());
    const response = await app.request("/v1/oauth/broker/unknown/config");
    expect(response.status).toBe(404);
    const err = await body(response, "ApiError");
    expect(err.error.code).toBe("not_found");
  });

  it("redirects callbacks strictly to 127.0.0.1 loopback and rejects malformed states", async () => {
    const app = testApp(unreachableDatabase());

    const good = await app.request(
      "/v1/oauth/broker/figma/callback?code=abc123&state=smx1.54321.csrf_token_0123456789&iss=https%3A%2F%2Fapi.figma.com",
    );
    expect(good.status).toBe(302);
    expect(good.headers.get("cache-control")).toBe("no-store");
    expect(good.headers.get("referrer-policy")).toBe("no-referrer");
    const location = new URL(good.headers.get("location") ?? "");
    expect(location.origin).toBe("http://127.0.0.1:54321");
    expect(location.pathname).toBe("/oauth/mcp/callback");
    expect(location.searchParams.get("code")).toBe("abc123");
    expect(location.searchParams.get("state")).toBe("csrf_token_0123456789");
    expect(location.searchParams.get("iss")).toBe("https://api.figma.com");

    for (const badState of [
      "",
      "not-a-valid-state",
      "smx1.80.csrf_token_0123456789",
      "smx1.70000.csrf_token_0123456789",
      "smx1.54321.short",
      "https://evil.example/callback",
    ]) {
      const bad = await app.request(
        `/v1/oauth/broker/figma/callback?code=abc&state=${encodeURIComponent(badState)}`,
      );
      expect(bad.status).toBe(400);
    }
  });

  it("exchanges and refreshes tokens statelessly with provider-specific auth", async () => {
    const calls: { url: string; headers: Headers; body: string }[] = [];
    const broker = createOauthBroker(
      {
        figma: { clientId: "fig-id", clientSecret: "fig-secret" },
        slack: { clientId: "slk-id", clientSecret: "slk-secret" },
      },
      "https://api.sikemux.com",
      async (input, init) => {
        const url = String(input);
        const headers = new Headers(init?.headers);
        const rawBody = typeof init?.body === "string" ? init.body : "";
        calls.push({ url, headers, body: rawBody });
        if (url.includes("figma")) {
          return Response.json({
            access_token: "fig-access",
            refresh_token: "fig-refresh",
            expires_in: 3600,
            scope: "mcp:connect",
          });
        }
        return Response.json({
          ok: true,
          authed_user: {
            access_token: "xoxp-user",
            refresh_token: "xoxe-refresh",
            expires_in: 43200,
            scope: "chat:write,channels:read",
          },
        });
      },
    );
    const app = testApp(unreachableDatabase(), undefined, {
      oauthBroker: broker,
    });

    const cfgRes = await app.request("/v1/oauth/broker/figma/config");
    expect(cfgRes.status).toBe(200);
    const cfg = await body(cfgRes, "OauthBrokerConfig");
    expect(cfg.clientId).toBe("fig-id");
    expect(cfg.redirectUri).toBe(
      "https://api.sikemux.com/v1/oauth/broker/figma/callback",
    );

    const exRes = await app.request("/v1/oauth/broker/figma/exchange", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        code: "code-1",
        codeVerifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        redirectUri: "https://api.sikemux.com/v1/oauth/broker/figma/callback",
        resource: "https://mcp.figma.com/mcp",
      }),
    });
    expect(exRes.status).toBe(200);
    expect(exRes.headers.get("cache-control")).toBe("no-store");
    const figTokens = await body(exRes, "OauthBrokerTokens");
    expect(figTokens).toEqual({
      accessToken: "fig-access",
      refreshToken: "fig-refresh",
      expiresIn: 3600,
      scope: "mcp:connect",
    });
    expect(calls[0]?.headers.get("authorization")).toBe(
      `Basic ${Buffer.from("fig-id:fig-secret").toString("base64")}`,
    );

    const slkRes = await app.request("/v1/oauth/broker/slack/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ refreshToken: "xoxe-old" }),
    });
    expect(slkRes.status).toBe(200);
    const slkTokens = await body(slkRes, "OauthBrokerTokens");
    expect(slkTokens.accessToken).toBe("xoxp-user");
    expect(slkTokens.refreshToken).toBe("xoxe-refresh");
    const slackForm = new URLSearchParams(calls[1]?.body ?? "");
    expect(slackForm.get("client_id")).toBe("slk-id");
    expect(slackForm.get("client_secret")).toBe("slk-secret");
    expect(slackForm.get("grant_type")).toBe("refresh_token");

    const revRes = await app.request("/v1/oauth/broker/figma/revoke", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        token: "fig-refresh",
        tokenTypeHint: "refresh_token",
      }),
    });
    expect(revRes.status).toBe(204);
  });

  it("rejects mismatched redirectUri and mismatched env var pairs", async () => {
    const problems: string[] = [];
    readOauthBroker({ OAUTH_BROKER_GOOGLE_CLIENT_ID: "only-id" }, problems);
    expect(problems).toEqual([
      "OAUTH_BROKER_GOOGLE_CLIENT_ID and OAUTH_BROKER_GOOGLE_CLIENT_SECRET must be set together",
    ]);

    const disabledProblems: string[] = [];
    expect(
      readOauthBroker(
        {
          OAUTH_BROKER_ENABLED: "false",
          OAUTH_BROKER_FIGMA_CLIENT_ID: "fig-id",
          OAUTH_BROKER_FIGMA_CLIENT_SECRET: "fig-secret",
        },
        disabledProblems,
      ),
    ).toEqual({});
    expect(disabledProblems).toEqual([]);

    const broker = createOauthBroker(
      { asana: { clientId: "a-id", clientSecret: "a-sec" } },
      "https://api.sikemux.com",
    );
    const app = testApp(unreachableDatabase(), undefined, {
      oauthBroker: broker,
    });
    const res = await app.request("/v1/oauth/broker/asana/exchange", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        code: "c1",
        codeVerifier: "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        redirectUri: "https://evil.example/callback",
      }),
    });
    expect(res.status).toBe(400);
  });
});
