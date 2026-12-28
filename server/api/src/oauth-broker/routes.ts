import { Hono } from "hono";

import type { Services } from "../app.ts";
import { ApiFailure, readBody, type Env } from "../http.ts";
import { clientAddress, limit } from "../limits.ts";
import {
  lookupProvider,
  parseHandoffState,
  parseLoopbackState,
} from "./providers.ts";

const LOOPBACK_CALLBACK_PATH = "/oauth/mcp/callback";
const MAX_FORWARDED_PARAM_LEN = 4096;

function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

function renderHandoffPage(opts: {
  displayName: string;
  provider: string;
  mode: "mobile" | "web" | "poll";
  ok: boolean;
}): string {
  const title = opts.ok
    ? `${escapeHtml(opts.displayName)} connected`
    : `${escapeHtml(opts.displayName)} sign-in did not finish`;
  const detail = opts.ok
    ? "Return to Sikemux to finish connecting this account. You can close this window."
    : "Return to Sikemux to see what happened or try signing in again.";
  const returnLink =
    opts.mode === "mobile"
      ? `<p><a href="sikemux://oauth/done?provider=${encodeURIComponent(opts.provider)}&amp;ok=${opts.ok ? "1" : "0"}">Return to Sikemux</a></p>`
      : "";
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${title}</title><style>body{font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;margin:0;min-height:100vh;display:grid;place-items:center;background:#111317;color:#f3f5f8}main{max-width:420px;padding:28px;border-radius:14px;background:#191d24;border:1px solid #2b313c;text-align:center}h1{font-size:18px;margin:0 0 10px}p{font-size:14px;line-height:1.5;color:#a8b3c2;margin:0 0 14px}a{display:inline-block;padding:10px 18px;border-radius:9px;background:#e8ecf2;color:#111317;font-weight:600;text-decoration:none}</style></head><body><main><h1>${title}</h1><p>${detail}</p>${returnLink}</main></body></html>`;
}

/**
 * Strictly stateless OAuth broker for non-DCR Remote MCP & Microsoft Graph providers.
 * Holds only provider client_id/client_secret from env vars and never stores
 * user access or refresh tokens (short-lived single-use callback handoffs store
 * only the ephemeral authorization code until consumed once).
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
    .post(
      "/:provider/handoff",
      perAddress("oauth-broker-handoff", 30),
      async (c) => {
        const request = await readBody(c, "OauthBrokerHandoffRequest");
        const handoff = await oauthBroker.createHandoff(
          c.req.param("provider"),
          request,
          clientAddress(c),
        );
        c.header("cache-control", "no-store");
        return c.json(handoff);
      },
    )
    .post(
      "/:provider/handoff/:handoffId/poll",
      perAddress("oauth-broker-handoff-poll", 240),
      async (c) => {
        const request = await readBody(c, "OauthBrokerHandoffPollRequest");
        const outcome = await oauthBroker.pollHandoff(
          c.req.param("provider"),
          c.req.param("handoffId"),
          request,
        );
        c.header("cache-control", "no-store");
        return c.json(outcome);
      },
    )
    .get(
      "/:provider/callback",
      perAddress("oauth-broker-callback", 60),
      async (c) => {
        const provider = c.req.param("provider");
        if (!lookupProvider(provider)) {
          throw new ApiFailure(
            404,
            "not_found",
            `Unknown OAuth broker provider "${provider}".`,
          );
        }
        const rawState = c.req.query("state");
        const parsedLoopback = parseLoopbackState(rawState);
        if (parsedLoopback) {
          const target = new URL(`http://127.0.0.1${LOOPBACK_CALLBACK_PATH}`);
          target.port = String(parsedLoopback.port);
          target.searchParams.set("state", parsedLoopback.csrf);
          for (const key of ["code", "iss", "error", "error_description"]) {
            const value = c.req.query(key);
            if (value && value.length <= MAX_FORWARDED_PARAM_LEN) {
              target.searchParams.set(key, value);
            }
          }
          c.header("cache-control", "no-store");
          c.header("referrer-policy", "no-referrer");
          return c.redirect(target.toString(), 302);
        }

        const parsedHandoff = parseHandoffState(rawState);
        if (parsedHandoff) {
          const code = c.req.query("code");
          const iss = c.req.query("iss");
          const error = c.req.query("error");
          const errorDescription = c.req.query("error_description");
          const completed = await oauthBroker.completeHandoff(
            provider,
            parsedHandoff.handoffId,
            parsedHandoff.mode,
            {
              ...(code !== undefined ? { code } : {}),
              ...(iss !== undefined ? { iss } : {}),
              ...(error !== undefined ? { error } : {}),
              ...(errorDescription !== undefined ? { errorDescription } : {}),
            },
          );
          c.header("cache-control", "no-store");
          c.header("referrer-policy", "no-referrer");
          c.header("x-frame-options", "DENY");
          c.header(
            "content-security-policy",
            "default-src 'none'; style-src 'unsafe-inline'",
          );
          return c.html(
            renderHandoffPage({
              displayName: completed.displayName,
              provider: completed.provider,
              mode: completed.mode,
              ok: completed.ok,
            }),
            200,
          );
        }

        throw new ApiFailure(
          400,
          "bad_request",
          "OAuth callback state is missing or invalid.",
        );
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
