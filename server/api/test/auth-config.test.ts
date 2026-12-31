import facts from "@sikemux/protocol/release.json" with { type: "json" };
import { afterAll, describe, expect, it } from "vitest";

import {
  createClerkAuthProvider,
  type AuthProvider,
} from "../src/auth-provider.ts";
import { loadConfig } from "../src/config.ts";
import { RateLimiter } from "../src/limits.ts";
import { readNetwork } from "../src/network/network.ts";
import {
  APP_ORIGIN,
  body,
  joinKeyFile,
  joinSigner,
  testApp,
  unreachableDatabase,
} from "./support.ts";
import { verifier } from "./tokens.ts";

const database = unreachableDatabase();
afterAll(() => database.close());

describe("GET /v1/auth/config", () => {
  it("returns the unified Cloud discovery contract without authentication", async () => {
    const app = testApp(database);
    const [authRes, networkRes] = await Promise.all([
      app.request("/v1/auth/config"),
      app.request("/v1/network"),
    ]);
    expect(authRes.status).toBe(200);
    const authConfig = await body(authRes, "AuthConfig");
    const network = await body(networkRes, "Network");

    expect(authConfig).toEqual({
      schemaVersion: 1,
      serverName: "Sikemux",
      provider: "clerk",
      authMode: "clerk",
      apiOrigin: "https://api.sikemux.com",
      appOrigin: APP_ORIGIN,
      allowedDomains: [],
      clerk: {
        issuer: "https://clerk.sikemux.com",
        frontendApi: "https://clerk.sikemux.com",
        publishableKey: facts.accounts.production.clerkPublishableKey,
        signInUrl: `${APP_ORIGIN}/sign-in`,
        macClientId: "mac_client",
        authorizeUrl: "https://clerk.sikemux.com/oauth/authorize",
        macAuthorizeUrl: "https://clerk.sikemux.com/oauth/authorize",
        scopes: ["profile", "email"],
      },
      joinPublicKey: joinSigner.publicKey,
      joinKeyId: joinSigner.keyId,
      network,
      push: {
        mode: "cloud",
        relayAllowed: false,
      },
      features: ["orgs", "orgVault", "cloudPush"],
    });
  });

  it("reuses services.network overrides and sets cache-control + ETag/304", async () => {
    const network = readNetwork(
      {
        RELAY_URL: "https://relay.acme.example",
        RELAY_REGION: "eu",
        RELAY_QUIC_PORT: "none",
        MINIMUM_VERSION_MACOS_STABLE: "0.5.0",
      },
      [],
    );
    const authProvider = createClerkAuthProvider({
      serverName: "Sikemux Cloud EU",
      iconUrl: "https://api.sikemux.com/brand/icon.png",
      apiOrigin: "https://api.sikemux.com",
      appOrigin: APP_ORIGIN,
      issuer: "https://clerk.sikemux.com",
      macClientId: "client_eu_123",
      publishableKey: "pk_live_custom_key",
      network,
      clerk: null,
      verifier,
      macSignIn: { accessToken: () => Promise.resolve(null) },
    });
    const app = testApp(database, new RateLimiter(), {
      network,
      authProvider,
      webhookSecret: "whsec_secret_must_never_leak",
      relayAccessToken: "r".repeat(40),
    });

    const first = await app.request("/v1/auth/config");
    expect(first.status).toBe(200);
    expect(first.headers.get("cache-control")).toBe("public, max-age=300");
    const tag = first.headers.get("etag");
    expect(tag).toBeTruthy();

    const text = await first.text();
    expect(text).not.toContain("whsec_secret_must_never_leak");
    expect(text).not.toContain("r".repeat(40));
    expect(text).not.toContain("sk_live_");
    expect(text).not.toContain("sk_test_");

    const parsed = JSON.parse(text) as Record<string, unknown>;
    expect(parsed).toMatchObject({
      schemaVersion: 1,
      serverName: "Sikemux Cloud EU",
      iconUrl: "https://api.sikemux.com/brand/icon.png",
      authMode: "clerk",
      provider: "clerk",
      clerk: {
        frontendApi: "https://clerk.sikemux.com",
        publishableKey: "pk_live_custom_key",
        macClientId: "client_eu_123",
        macAuthorizeUrl: "https://clerk.sikemux.com/oauth/authorize",
      },
      network,
    });

    const cached = await app.request("/v1/auth/config", {
      headers: { "if-none-match": tag ?? "" },
    });
    expect(cached.status).toBe(304);
  });

  it("enriches an extension OIDC provider with schemaVersion, authMode, and services.network", async () => {
    const network = readNetwork(
      {
        RELAY_URL: "https://relay.acme.example",
        RELAY_REGION: "ap-south-1",
      },
      [],
    );
    const oidcProvider: AuthProvider = {
      kind: "oidc",
      discoveryConfig: () =>
        Promise.resolve({
          provider: "oidc",
          serverName: "Acme Corp",
          apiOrigin: "https://sikemux.acme.example",
          appOrigin: "https://sikemux.acme.example",
          allowedDomains: ["acme.example"],
          oidc: {
            providerKind: "okta",
            label: "Continue with Okta",
            icon: "okta",
            issuer: "https://acme.okta.com/oauth2/default",
            clientId: "0oa_public_client",
            authorizationEndpoint:
              "https://acme.okta.com/oauth2/default/v1/authorize",
            tokenEndpoint: "https://acme.okta.com/oauth2/default/v1/token",
            scopes: ["openid", "profile", "email", "offline_access"],
            authorizeUrl: "https://sikemux.acme.example/v1/auth/oidc/start",
            exchangeUrl: "https://sikemux.acme.example/v1/auth/oidc/exchange",
            macExchangeUrl:
              "https://sikemux.acme.example/v1/auth/oidc/mac/exchange",
            mobileExchangeUrl:
              "https://sikemux.acme.example/v1/auth/oidc/mobile/exchange",
            refreshUrl: "https://sikemux.acme.example/v1/auth/oidc/refresh",
            logoutUrl: "https://sikemux.acme.example/v1/auth/oidc/logout",
            pkceRequired: true,
          },
          push: { mode: "none", relayAllowed: false },
          features: ["orgs", "orgVault", "directOidc", "privateRelay"],
          policyPublicKey: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
          policyKeyId: "org-policy-k2",
          policyPublicKeys: [
            {
              keyId: "org-policy-k2",
              publicKey: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            },
            {
              keyId: "org-policy-k1",
              publicKey: "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=",
            },
          ],
        }),
      verifier,
      macSignIn: { accessToken: () => Promise.resolve(null) },
      directory: null,
      sessions: null,
    };

    const app = testApp(database, new RateLimiter(), {
      network,
      authProvider: oidcProvider,
    });
    const response = await app.request("/v1/auth/config");
    expect(response.status).toBe(200);
    const parsed = await body(response, "AuthConfig");
    expect(parsed.schemaVersion).toBe(1);
    expect(parsed.provider).toBe("oidc");
    expect(parsed.authMode).toBe("oidc");
    expect(parsed.serverName).toBe("Acme Corp");
    expect(parsed.joinPublicKey).toBe(joinSigner.publicKey);
    expect(parsed.joinKeyId).toBe(joinSigner.keyId);
    expect(parsed.policyPublicKey).toBe(
      "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    );
    expect(parsed.policyKeyId).toBe("org-policy-k2");
    expect(parsed.policyPublicKeys).toEqual([
      {
        keyId: "org-policy-k2",
        publicKey: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
      },
      {
        keyId: "org-policy-k1",
        publicKey: "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=",
      },
    ]);
    expect(parsed.network).toEqual(network);
    expect(parsed.push).toEqual({ mode: "none", relayAllowed: false });
  });

  it("rate limits public requests to 60 per minute per address", async () => {
    const app = testApp(database);
    const headers = { "x-forwarded-for": "198.51.100.42" };
    for (let i = 0; i < 60; i++) {
      expect((await app.request("/v1/auth/config", { headers })).status).toBe(
        200,
      );
    }
    const refused = await app.request("/v1/auth/config", { headers });
    expect(refused.status).toBe(429);
    expect(await body(refused, "ApiError")).toMatchObject({
      error: { code: "rate_limited" },
    });
  });
});

describe("loadConfig auth discovery defaults", () => {
  const keyFile = joinKeyFile();
  const base = {
    DATABASE_URL: "postgresql://sikemux@localhost/sikemux",
    CLERK_ISSUER: "https://clerk.sikemux.com",
    CLERK_MAC_CLIENT_ID: "mac_client",
    JOIN_SIGNING_KEY_FILE: keyFile,
  };

  it("defaults serverName and Cloud clerkPublishableKey, and validates SERVER_ICON_URL", () => {
    const config = loadConfig(base);
    expect(config.serverName).toBe("Sikemux");
    expect(config.serverIconUrl).toBeNull();
    expect(config.clerkPublishableKey).toBe(
      facts.accounts.production.clerkPublishableKey,
    );

    const custom = loadConfig({
      ...base,
      SERVER_NAME: "Acme Internal",
      SERVER_ICON_URL: "https://sikemux.acme.example/icon.png",
      CLERK_PUBLISHABLE_KEY: "pk_live_override",
    });
    expect(custom.serverName).toBe("Acme Internal");
    expect(custom.serverIconUrl).toBe("https://sikemux.acme.example/icon.png");
    expect(custom.clerkPublishableKey).toBe("pk_live_override");

    expect(() =>
      loadConfig({
        ...base,
        SERVER_NAME: "x".repeat(121),
        SERVER_ICON_URL: "http://acme.example/icon.png",
      }),
    ).toThrow(
      "SERVER_NAME is longer than 120 characters; SERVER_ICON_URL is not an https URL like https://api.sikemux.com/brand/icon.png",
    );
  });
});
