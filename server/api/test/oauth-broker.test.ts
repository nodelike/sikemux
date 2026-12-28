import { describe, expect, it } from "vitest";

import {
  createOauthBroker,
  readOauthBroker,
} from "../src/oauth-broker/providers.ts";
import { migratedDatabase } from "./accounts.ts";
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

  it("supports mobile/web direct OAuth handoff lifecycle with single-use consumption, provider binding, and TTL expiry", async () => {
    let clockMs = 1_700_000_000_000;
    const broker = createOauthBroker(
      {
        microsoft: { clientId: "ms-id", clientSecret: "ms-secret" },
        google: { clientId: "g-id", clientSecret: "g-secret" },
      },
      "https://api.sikemux.com",
      async (_input, init) => {
        const rawBody = typeof init?.body === "string" ? init.body : "";
        const params = new URLSearchParams(rawBody);
        return Response.json({
          access_token: "ms-access",
          refresh_token: "ms-refresh",
          expires_in: 3600,
          scope: params.get("scope") ?? "Mail.ReadWrite Mail.Send",
        });
      },
      () => clockMs,
    );
    const app = testApp(unreachableDatabase(), undefined, {
      oauthBroker: broker,
    });

    // Verify Microsoft default scopes cover Mail.Send and Sites.Read.All.
    const msCfgRes = await app.request("/v1/oauth/broker/microsoft/config");
    expect(msCfgRes.status).toBe(200);
    const msCfg = await body(msCfgRes, "OauthBrokerConfig");
    expect(msCfg.defaultScopes).toEqual(
      expect.arrayContaining([
        "offline_access",
        "User.Read",
        "Mail.ReadWrite",
        "Mail.Send",
        "Calendars.ReadWrite",
        "Files.ReadWrite",
        "Sites.Read.All",
      ]),
    );

    // 1. Start a mobile handoff for Microsoft.
    const startRes = await app.request("/v1/oauth/broker/microsoft/handoff", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ mode: "mobile" }),
    });
    expect(startRes.status).toBe(200);
    expect(startRes.headers.get("cache-control")).toBe("no-store");
    const handoff = await body(startRes, "OauthBrokerHandoff");
    expect(handoff.state).toBe(`smx2.mobile.${handoff.handoffId}`);
    expect(handoff.expiresIn).toBe(300);

    // 2. Poll before callback -> pending.
    const pendingRes = await app.request(
      `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ pollToken: handoff.pollToken }),
      },
    );
    expect(pendingRes.status).toBe(200);
    const pending = await body(pendingRes, "OauthBrokerHandoffPollResponse");
    expect(pending).toEqual({ status: "pending" });

    // 3. Wrong poll token rejected with 401.
    const wrongPoll = await app.request(
      `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          pollToken: "wrong_poll_token_0123456789abcdefghijklm",
        }),
      },
    );
    expect(wrongPoll.status).toBe(401);

    // 4. Cross-provider callback rejected (google cannot complete microsoft handoff).
    const crossCb = await app.request(
      `/v1/oauth/broker/google/callback?code=evil&state=${encodeURIComponent(handoff.state)}`,
    );
    expect(crossCb.status).toBe(400);

    // 5. Legitimate provider callback renders safe HTML without leaking auth code.
    const cbRes = await app.request(
      `/v1/oauth/broker/microsoft/callback?code=ms-secret-auth-code&state=${encodeURIComponent(handoff.state)}`,
    );
    expect(cbRes.status).toBe(200);
    expect(cbRes.headers.get("cache-control")).toBe("no-store");
    expect(cbRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(cbRes.headers.get("x-frame-options")).toBe("DENY");
    const html = await cbRes.text();
    expect(html).toContain("sikemux://oauth/done?provider=microsoft");
    expect(html).not.toContain("ms-secret-auth-code");

    // 6. Replay callback rejected.
    const replayCb = await app.request(
      `/v1/oauth/broker/microsoft/callback?code=second&state=${encodeURIComponent(handoff.state)}`,
    );
    expect(replayCb.status).toBe(400);

    // 7. Poll consumes ready outcome once.
    const readyRes = await app.request(
      `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ pollToken: handoff.pollToken }),
      },
    );
    expect(readyRes.status).toBe(200);
    const ready = await body(readyRes, "OauthBrokerHandoffPollResponse");
    expect(ready).toEqual({
      status: "ready",
      code: "ms-secret-auth-code",
    });

    // 8. Second poll returns 404 (single-use deletion).
    const replayPoll = await app.request(
      `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ pollToken: handoff.pollToken }),
      },
    );
    expect(replayPoll.status).toBe(404);

    // 9. Refresh forwards optional scope cleanly.
    const refRes = await app.request("/v1/oauth/broker/microsoft/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        refreshToken: "ms-refresh",
        scope: "offline_access Mail.ReadWrite Mail.Send",
      }),
    });
    expect(refRes.status).toBe(200);
    const refTokens = await body(refRes, "OauthBrokerTokens");
    expect(refTokens.scope).toBe("offline_access Mail.ReadWrite Mail.Send");

    // 10. TTL expiry invalidates uncompleted handoffs.
    const expiringRes = await app.request(
      "/v1/oauth/broker/microsoft/handoff",
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ mode: "web" }),
      },
    );
    const expiring = await body(expiringRes, "OauthBrokerHandoff");
    clockMs += 301_000;
    const expiredCb = await app.request(
      `/v1/oauth/broker/microsoft/callback?code=late&state=${encodeURIComponent(expiring.state)}`,
    );
    expect(expiredCb.status).toBe(400);
  });

  it("persists smx2 handoffs in Postgres across pods, rejects mode mismatches, and enforces caps without evicting active sessions", async () => {
    const { database, drop } = await migratedDatabase();
    try {
      const clockMs = 1_700_000_000_000;
      const settings = {
        microsoft: { clientId: "ms-id", clientSecret: "ms-secret" },
      };
      // Two independent broker instances (simulating Pod A and Pod B) sharing Postgres.
      const podA = createOauthBroker(
        settings,
        "https://api.sikemux.com",
        fetch,
        () => clockMs,
        { db: database.db, maxPendingHandoffs: 3, maxPendingPerIp: 2 },
      );
      const podB = createOauthBroker(
        settings,
        "https://api.sikemux.com",
        fetch,
        () => clockMs,
        { db: database.db, maxPendingHandoffs: 3, maxPendingPerIp: 2 },
      );
      const appA = testApp(database, undefined, { oauthBroker: podA });
      const appB = testApp(database, undefined, { oauthBroker: podB });

      // 1. Pod A creates a mobile handoff from IP 198.51.100.10.
      const startRes = await appA.request(
        "/v1/oauth/broker/microsoft/handoff",
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            "x-forwarded-for": "198.51.100.10",
          },
          body: JSON.stringify({ mode: "mobile" }),
        },
      );
      expect(startRes.status).toBe(200);
      const handoff = await body(startRes, "OauthBrokerHandoff");

      // 2. Tampered callback mode (`web` instead of `mobile`) is rejected with 400 on Pod B
      //    and does NOT consume or corrupt the pending session.
      const tamperedCb = await appB.request(
        `/v1/oauth/broker/microsoft/callback?code=ms-code&state=${encodeURIComponent(`smx2.web.${handoff.handoffId}`)}`,
      );
      expect(tamperedCb.status).toBe(400);

      // 3. Per-IP cap (2) rejects the 3rd handoff from the same IP with 429 without evicting #1.
      const secondSameIp = await appA.request(
        "/v1/oauth/broker/microsoft/handoff",
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            "x-forwarded-for": "198.51.100.10",
          },
          body: JSON.stringify({ mode: "web" }),
        },
      );
      expect(secondSameIp.status).toBe(200);
      const thirdSameIp = await appA.request(
        "/v1/oauth/broker/microsoft/handoff",
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            "x-forwarded-for": "198.51.100.10",
          },
          body: JSON.stringify({ mode: "web" }),
        },
      );
      expect(thirdSameIp.status).toBe(429);

      // 4. Another IP fills global cap (3), then a 4th from a third IP gets 503 (never evicting #1).
      const otherIp = await appB.request("/v1/oauth/broker/microsoft/handoff", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-forwarded-for": "198.51.100.11",
        },
        body: JSON.stringify({ mode: "poll" }),
      });
      expect(otherIp.status).toBe(200);
      const globalOverflow = await appB.request(
        "/v1/oauth/broker/microsoft/handoff",
        {
          method: "POST",
          headers: {
            "content-type": "application/json",
            "x-forwarded-for": "198.51.100.12",
          },
          body: JSON.stringify({ mode: "poll" }),
        },
      );
      expect(globalOverflow.status).toBe(503);

      // 5. Original handoff #1 is still intact: Pod B completes it and Pod A polls it once.
      const cbRes = await appB.request(
        `/v1/oauth/broker/microsoft/callback?code=cross-pod-code&state=${encodeURIComponent(handoff.state)}`,
      );
      expect(cbRes.status).toBe(200);
      const cbHtml = await cbRes.text();
      expect(cbHtml).toContain("sikemux://oauth/done?provider=microsoft");
      expect(cbHtml).not.toContain("cross-pod-code");

      const pollRes = await appA.request(
        `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ pollToken: handoff.pollToken }),
        },
      );
      expect(pollRes.status).toBe(200);
      expect(await body(pollRes, "OauthBrokerHandoffPollResponse")).toEqual({
        status: "ready",
        code: "cross-pod-code",
      });

      // 6. Atomic single-use DELETE means Pod B gets 404 immediately after Pod A polled.
      const secondPoll = await appB.request(
        `/v1/oauth/broker/microsoft/handoff/${handoff.handoffId}/poll`,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ pollToken: handoff.pollToken }),
        },
      );
      expect(secondPoll.status).toBe(404);
    } finally {
      await drop();
    }
  });
});
