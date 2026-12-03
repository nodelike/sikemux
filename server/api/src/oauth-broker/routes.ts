import { Hono } from "hono";

import type { Services } from "../app.ts";
import { ApiFailure, readBody, type Env } from "../http.ts";
import { clientAddress, limit } from "../limits.ts";
import { lookupProvider, parseLoopbackState } from "./providers.ts";

const LOOPBACK_CALLBACK_PATH = "/oauth/mcp/callback";
const MAX_FORWARDED_PARAM_LEN = 4096;

/**
 * Strictly stateless OAuth broker for non-DCR Remote MCP providers.
 * Holds only provider client_id/client_secret from env vars and never stores
 * user access or refresh tokens.
 */
export function oauthBrokerRoutes({
  limiter,
  oauthBroker,
}: Pick<Services, "limiter" | "oauthBroker">) {
  const perAddress = (name: string, perMinute: number) =>
    limit<Env>(limiter, name, perMinute, clientAddress);

  return new Hono<Env>()
    .get("/:provider/config", perAddress("oauth-broker-config", 60), (c) => {
      const config = oauthBroker.config(c.req.param("provider"));
      c.header("cache-control", "no-store");
      return c.json(config);
    })
    .get(
      "/:provider/callback",
      perAddress("oauth-broker-callback", 60),
      (c) => {
        const provider = c.req.param("provider");
        if (!lookupProvider(provider)) {
          throw new ApiFailure(
            404,
            "not_found",
            `Unknown OAuth broker provider "${provider}".`,
          );
        }
        const parsed = parseLoopbackState(c.req.query("state"));
        if (!parsed) {
          throw new ApiFailure(
            400,
            "bad_request",
            "OAuth callback state is missing or invalid.",
          );
        }
        const target = new URL(`http://127.0.0.1${LOOPBACK_CALLBACK_PATH}`);
        target.port = String(parsed.port);
        target.searchParams.set("state", parsed.csrf);
        for (const key of ["code", "iss", "error", "error_description"]) {
          const value = c.req.query(key);
          if (value && value.length <= MAX_FORWARDED_PARAM_LEN) {
            target.searchParams.set(key, value);
          }
        }
        c.header("cache-control", "no-store");
        c.header("referrer-policy", "no-referrer");
        return c.redirect(target.toString(), 302);
      },
    )
    .post(
      "/:provider/exchange",
      perAddress("oauth-broker-exchange", 30),
      async (c) => {
        const request = await readBody(c, "OauthBrokerExchangeRequest");
        const tokens = await oauthBroker.exchange(
          c.req.param("provider"),
          request,
          c.get("log"),
        );
        c.header("cache-control", "no-store");
        return c.json(tokens);
      },
    )
    .post(
      "/:provider/refresh",
      perAddress("oauth-broker-refresh", 120),
      async (c) => {
        const request = await readBody(c, "OauthBrokerRefreshRequest");
        const tokens = await oauthBroker.refresh(
          c.req.param("provider"),
          request,
          c.get("log"),
        );
        c.header("cache-control", "no-store");
        return c.json(tokens);
      },
    )
    .post(
      "/:provider/revoke",
      perAddress("oauth-broker-revoke", 30),
      async (c) => {
        const request = await readBody(c, "OauthBrokerRevokeRequest");
        await oauthBroker.revoke(
          c.req.param("provider"),
          request,
          c.get("log"),
        );
        c.header("cache-control", "no-store");
        return c.body(null, 204);
      },
    );
}
