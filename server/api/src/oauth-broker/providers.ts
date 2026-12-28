import { createHash, randomBytes, timingSafeEqual } from "node:crypto";

import type { Kysely } from "kysely";
import type {
  OauthBrokerConfig,
  OauthBrokerExchangeRequest,
  OauthBrokerHandoff,
  OauthBrokerHandoffMode,
  OauthBrokerHandoffPollRequest,
  OauthBrokerHandoffPollResponse,
  OauthBrokerHandoffRequest,
  OauthBrokerRefreshRequest,
  OauthBrokerRevokeRequest,
  OauthBrokerTokens,
  OauthParam,
} from "@sikemux/protocol";

import type { Tables } from "../db.ts";
import { ApiFailure } from "../http.ts";
import type { Logger } from "../log.ts";

const TIMEOUT_MS = 10_000;
const LOOPBACK_STATE = /^smx1\.(\d{4,5})\.([A-Za-z0-9_-]{16,128})$/;
const HANDOFF_STATE = /^smx2\.(mobile|web|poll)\.([A-Za-z0-9_-]{24,96})$/;
const HANDOFF_ID = /^[A-Za-z0-9_-]{24,96}$/;
const HANDOFF_TTL_SECONDS = 300;
const HANDOFF_TTL_MS = HANDOFF_TTL_SECONDS * 1000;
const DEFAULT_MAX_PENDING_HANDOFFS = 2048;
const DEFAULT_MAX_PENDING_PER_IP = 16;

type Fetch = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export interface BrokerProviderSpec {
  readonly id: BrokerProviderId;
  readonly displayName: string;
  readonly envPrefix: string;
  readonly authorizationEndpoint: string;
  readonly tokenEndpoint: string;
  readonly revocationEndpoint: string | null;
  readonly defaultScopes: readonly string[];
  readonly extraAuthParams: readonly OauthParam[];
  readonly issuer?: string;
  readonly issParameterSupported: boolean;
  readonly sendResource: boolean;
  readonly tokenAuthMethod: "client_secret_post" | "client_secret_basic";
}

export type BrokerProviderId =
  "google" | "slack" | "microsoft" | "figma" | "asana" | "hubspot";

export interface BrokerClientCredentials {
  clientId: string;
  clientSecret: string;
}

export type OauthBrokerSettings = Partial<
  Record<BrokerProviderId, BrokerClientCredentials>
>;

export const BROKER_PROVIDERS: Readonly<
  Record<BrokerProviderId, BrokerProviderSpec>
> = {
  google: {
    id: "google",
    displayName: "Google Workspace",
    envPrefix: "OAUTH_BROKER_GOOGLE",
    authorizationEndpoint: "https://accounts.google.com/o/oauth2/v2/auth",
    tokenEndpoint: "https://oauth2.googleapis.com/token",
    revocationEndpoint: "https://oauth2.googleapis.com/revoke",
    defaultScopes: ["openid", "email"],
    extraAuthParams: [
      { key: "access_type", value: "offline" },
      { key: "prompt", value: "consent" },
      { key: "include_granted_scopes", value: "true" },
    ],
    issParameterSupported: false,
    sendResource: false,
    tokenAuthMethod: "client_secret_post",
  },
  slack: {
    id: "slack",
    displayName: "Slack",
    envPrefix: "OAUTH_BROKER_SLACK",
    authorizationEndpoint: "https://slack.com/oauth/v2_user/authorize",
    tokenEndpoint: "https://slack.com/api/oauth.v2.user.access",
    revocationEndpoint: null,
    defaultScopes: [
      "channels:history",
      "channels:read",
      "chat:write",
      "files:read",
      "groups:history",
      "groups:read",
      "im:history",
      "im:read",
      "mpim:history",
      "mpim:read",
      "reactions:read",
      "reactions:write",
      "search:read.public",
      "search:read.private",
      "search:read.im",
      "search:read.mpim",
      "users:read",
    ],
    extraAuthParams: [],
    issParameterSupported: false,
    sendResource: false,
    tokenAuthMethod: "client_secret_post",
  },
  microsoft: {
    id: "microsoft",
    displayName: "Microsoft 365",
    envPrefix: "OAUTH_BROKER_MICROSOFT",
    authorizationEndpoint:
      "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    tokenEndpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    revocationEndpoint: null,
    defaultScopes: [
      "offline_access",
      "User.Read",
      "Mail.ReadWrite",
      "Mail.Send",
      "Calendars.ReadWrite",
      "Files.ReadWrite",
      "Sites.Read.All",
    ],
    extraAuthParams: [],
    issParameterSupported: false,
    sendResource: false,
    tokenAuthMethod: "client_secret_post",
  },
  figma: {
    id: "figma",
    displayName: "Figma",
    envPrefix: "OAUTH_BROKER_FIGMA",
    authorizationEndpoint: "https://www.figma.com/oauth/mcp",
    tokenEndpoint: "https://api.figma.com/v1/oauth/token",
    revocationEndpoint: "https://api.figma.com/v1/oauth/revoke",
    defaultScopes: ["mcp:connect"],
    extraAuthParams: [],
    issuer: "https://api.figma.com",
    issParameterSupported: true,
    sendResource: true,
    tokenAuthMethod: "client_secret_basic",
  },
  asana: {
    id: "asana",
    displayName: "Asana",
    envPrefix: "OAUTH_BROKER_ASANA",
    authorizationEndpoint: "https://app.asana.com/-/oauth_authorize",
    tokenEndpoint: "https://app.asana.com/-/oauth_token",
    revocationEndpoint: "https://app.asana.com/-/oauth_revoke",
    defaultScopes: ["default"],
    extraAuthParams: [],
    issParameterSupported: false,
    sendResource: true,
    tokenAuthMethod: "client_secret_post",
  },
  hubspot: {
    id: "hubspot",
    displayName: "HubSpot",
    envPrefix: "OAUTH_BROKER_HUBSPOT",
    authorizationEndpoint: "https://mcp.hubspot.com/oauth/authorize/user",
    tokenEndpoint: "https://mcp.hubspot.com/oauth/v3/token",
    revocationEndpoint: null,
    defaultScopes: [],
    extraAuthParams: [],
    issParameterSupported: false,
    sendResource: true,
    tokenAuthMethod: "client_secret_post",
  },
};

export function lookupProvider(raw: string): BrokerProviderSpec | null {
  const key = raw.trim().toLowerCase();
  if (Object.hasOwn(BROKER_PROVIDERS, key)) {
    return BROKER_PROVIDERS[key as BrokerProviderId];
  }
  return null;
}

export function readOauthBroker(
  env: NodeJS.ProcessEnv,
  problems: string[],
): OauthBrokerSettings {
  const rawEnabled = env.OAUTH_BROKER_ENABLED?.trim().toLowerCase();
  if (
    rawEnabled !== undefined &&
    ["0", "false", "no", "off"].includes(rawEnabled)
  ) {
    return {};
  }
  const settings: OauthBrokerSettings = {};
  for (const spec of Object.values(BROKER_PROVIDERS)) {
    const idKey = `${spec.envPrefix}_CLIENT_ID`;
    const secretKey = `${spec.envPrefix}_CLIENT_SECRET`;
    const clientId = env[idKey]?.trim() || null;
    const clientSecret = env[secretKey]?.trim() || null;
    if ((clientId === null) !== (clientSecret === null)) {
      problems.push(`${idKey} and ${secretKey} must be set together`);
      continue;
    }
    if (clientId && clientSecret) {
      settings[spec.id] = { clientId, clientSecret };
    }
  }
  return settings;
}

export function parseLoopbackState(
  rawState: string | undefined,
): { port: number; csrf: string } | null {
  if (!rawState) return null;
  const match = LOOPBACK_STATE.exec(rawState);
  if (!match) return null;
  const port = Number(match[1]);
  const csrf = match[2];
  if (!Number.isInteger(port) || port < 1024 || port > 65535 || !csrf) {
    return null;
  }
  return { port, csrf };
}

export function parseHandoffState(
  rawState: string | undefined,
): { mode: OauthBrokerHandoffMode; handoffId: string } | null {
  if (!rawState) return null;
  const match = HANDOFF_STATE.exec(rawState);
  if (!match) return null;
  const mode = match[1] as OauthBrokerHandoffMode;
  const handoffId = match[2];
  if (!handoffId) return null;
  return { mode, handoffId };
}

export interface OauthBrokerHandoffCallbackInput {
  code?: string;
  iss?: string;
  error?: string;
  errorDescription?: string;
}

export interface OauthBroker {
  config(providerId: string): OauthBrokerConfig;
  redirectUri(providerId: string): string;
  createHandoff(
    providerId: string,
    request: OauthBrokerHandoffRequest,
    clientIp?: string,
  ): Promise<OauthBrokerHandoff>;
  completeHandoff(
    providerId: string,
    handoffId: string,
    expectedMode: OauthBrokerHandoffMode,
    callback: OauthBrokerHandoffCallbackInput,
  ): Promise<{
    displayName: string;
    provider: BrokerProviderId;
    mode: OauthBrokerHandoffMode;
    ok: boolean;
  }>;
  pollHandoff(
    providerId: string,
    handoffId: string,
    request: OauthBrokerHandoffPollRequest,
  ): Promise<OauthBrokerHandoffPollResponse>;
  exchange(
    providerId: string,
    request: OauthBrokerExchangeRequest,
    log: Logger,
  ): Promise<OauthBrokerTokens>;
  refresh(
    providerId: string,
    request: OauthBrokerRefreshRequest,
    log: Logger,
  ): Promise<OauthBrokerTokens>;
  revoke(
    providerId: string,
    request: OauthBrokerRevokeRequest,
    log: Logger,
  ): Promise<void>;
}

export interface OauthBrokerOptions {
  /** Shared Postgres store for multi-pod handoff state; omit only in stateless unit tests. */
  db?: Kysely<Tables> | null;
  maxPendingHandoffs?: number;
  maxPendingPerIp?: number;
}

interface PendingHandoff {
  provider: BrokerProviderId;
  mode: OauthBrokerHandoffMode;
  pollTokenHash: Buffer;
  clientIp: string;
  expiresAtMs: number;
  outcome:
    | { status: "pending" }
    | { status: "ready"; code: string; iss?: string }
    | { status: "error"; error: string; errorDescription?: string };
}

function hashPollToken(token: string): Buffer {
  return createHash("sha256").update(token, "utf8").digest();
}

export function createOauthBroker(
  settings: OauthBrokerSettings,
  apiOrigin: string,
  fetcher: Fetch = fetch,
  now: () => number = () => Date.now(),
  options: OauthBrokerOptions = {},
): OauthBroker {
  const baseOrigin = apiOrigin.replace(/\/+$/, "");
  const db = options.db ?? null;
  const maxPendingHandoffs =
    options.maxPendingHandoffs ?? DEFAULT_MAX_PENDING_HANDOFFS;
  const maxPendingPerIp = options.maxPendingPerIp ?? DEFAULT_MAX_PENDING_PER_IP;
  const pendingHandoffs = new Map<string, PendingHandoff>();

  const pruneExpiredHandoffs = (currentMs: number) => {
    for (const [id, entry] of pendingHandoffs) {
      if (entry.expiresAtMs <= currentMs) {
        pendingHandoffs.delete(id);
      }
    }
  };

  const resolveConfigured = (providerId: string) => {
    const spec = lookupProvider(providerId);
    if (!spec) {
      throw new ApiFailure(
        404,
        "not_found",
        `Unknown OAuth broker provider "${providerId}".`,
      );
    }
    const creds = settings[spec.id];
    if (!creds) {
      throw new ApiFailure(
        503,
        "unavailable",
        `${spec.displayName} OAuth is not configured on this Sikemux server yet. Sign in with a Bearer token or configure ${spec.envPrefix}_CLIENT_ID and ${spec.envPrefix}_CLIENT_SECRET.`,
      );
    }
    return { spec, creds };
  };

  const callbackUrlFor = (spec: BrokerProviderSpec) =>
    `${baseOrigin}/v1/oauth/broker/${spec.id}/callback`;

  const postForm = async (
    spec: BrokerProviderSpec,
    creds: BrokerClientCredentials,
    endpoint: string,
    fields: Record<string, string>,
  ) => {
    const form = new URLSearchParams(fields);
    const headers: Record<string, string> = {
      accept: "application/json",
      "content-type": "application/x-www-form-urlencoded",
    };
    if (spec.tokenAuthMethod === "client_secret_basic") {
      const encoded = Buffer.from(
        `${creds.clientId}:${creds.clientSecret}`,
      ).toString("base64");
      headers.authorization = `Basic ${encoded}`;
    } else {
      form.set("client_id", creds.clientId);
      form.set("client_secret", creds.clientSecret);
    }
    return fetcher(endpoint, {
      method: "POST",
      headers,
      body: form.toString(),
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
  };

  const parseTokenResponse = async (
    spec: BrokerProviderSpec,
    response: Response,
    log: Logger,
  ): Promise<OauthBrokerTokens> => {
    const payload = (await response.json().catch(() => null)) as Record<
      string,
      unknown
    > | null;
    if (response.status >= 500 || response.status === 429) {
      log.warn(
        { provider: spec.id, status: response.status },
        "upstream OAuth token endpoint unavailable",
      );
      throw new ApiFailure(
        503,
        "unavailable",
        `${spec.displayName} OAuth service is temporarily unavailable. Try again.`,
      );
    }
    if (!response.ok || payload?.ok === false) {
      const detail =
        readString(payload?.error_description) ?? readString(payload?.error);
      throw new ApiFailure(
        401,
        "unauthorized",
        detail
          ? `${spec.displayName} refused the OAuth request: ${detail}`
          : `${spec.displayName} refused the OAuth request.`,
      );
    }
    const tokenObj =
      readString(payload?.access_token) !== undefined
        ? payload
        : isRecord(payload?.authed_user)
          ? payload.authed_user
          : null;
    const accessToken = readString(tokenObj?.access_token);
    if (!accessToken) {
      log.warn(
        { provider: spec.id },
        "upstream OAuth token response missing access_token",
      );
      throw new ApiFailure(
        503,
        "unavailable",
        `${spec.displayName} returned an unexpected OAuth token response.`,
      );
    }
    const refreshToken = readString(tokenObj?.refresh_token);
    const expiresIn = readNonNegativeInt(tokenObj?.expires_in);
    const scope = readString(tokenObj?.scope);
    return {
      accessToken,
      ...(refreshToken !== undefined ? { refreshToken } : {}),
      ...(expiresIn !== undefined ? { expiresIn } : {}),
      ...(scope !== undefined ? { scope } : {}),
    };
  };

  return {
    config(providerId) {
      const { spec, creds } = resolveConfigured(providerId);
      return {
        provider: spec.id,
        displayName: spec.displayName,
        clientId: creds.clientId,
        authorizationEndpoint: spec.authorizationEndpoint,
        redirectUri: callbackUrlFor(spec),
        defaultScopes: [...spec.defaultScopes],
        extraAuthParams: spec.extraAuthParams.map((param) => ({ ...param })),
        ...(spec.issuer ? { issuer: spec.issuer } : {}),
        issParameterSupported: spec.issParameterSupported,
        sendResource: spec.sendResource,
      };
    },

    redirectUri(providerId) {
      const spec = lookupProvider(providerId);
      if (!spec) {
        throw new ApiFailure(
          404,
          "not_found",
          `Unknown OAuth broker provider "${providerId}".`,
        );
      }
      return callbackUrlFor(spec);
    },

    async createHandoff(providerId, request, clientIp = "") {
      const { spec } = resolveConfigured(providerId);
      const currentMs = now();
      const nowDate = new Date(currentMs);
      const expiresAt = new Date(currentMs + HANDOFF_TTL_MS);
      const normalizedIp = clientIp.trim().slice(0, 128);
      const mode: OauthBrokerHandoffMode = request.mode ?? "poll";
      const handoffId = randomBytes(24).toString("base64url");
      const pollToken = randomBytes(32).toString("base64url");
      const pollTokenHash = hashPollToken(pollToken);

      if (db) {
        await db
          .deleteFrom("oauth_broker_handoffs")
          .where("expires_at", "<=", nowDate)
          .execute();
        const totalRow = await db
          .selectFrom("oauth_broker_handoffs")
          .select((eb) => eb.fn.countAll<string>().as("count"))
          .where("expires_at", ">", nowDate)
          .executeTakeFirst();
        if (Number(totalRow?.count ?? 0) >= maxPendingHandoffs) {
          throw new ApiFailure(
            503,
            "unavailable",
            "OAuth sign-in handoff capacity is temporarily full. Retry shortly.",
            {},
            15,
          );
        }
        if (normalizedIp) {
          const ipRow = await db
            .selectFrom("oauth_broker_handoffs")
            .select((eb) => eb.fn.countAll<string>().as("count"))
            .where("client_ip", "=", normalizedIp)
            .where("expires_at", ">", nowDate)
            .executeTakeFirst();
          if (Number(ipRow?.count ?? 0) >= maxPendingPerIp) {
            throw new ApiFailure(
              429,
              "rate_limited",
              "Too many active OAuth sign-in handoffs from this address. Finish or wait for an existing sign-in to expire.",
              {},
              30,
            );
          }
        }
        await db
          .insertInto("oauth_broker_handoffs")
          .values({
            handoff_id: handoffId,
            provider: spec.id,
            mode,
            poll_token_sha256: pollTokenHash,
            client_ip: normalizedIp,
            status: "pending",
            code: null,
            iss: null,
            error: null,
            error_description: null,
            expires_at: expiresAt,
          })
          .execute();
      } else {
        pruneExpiredHandoffs(currentMs);
        if (pendingHandoffs.size >= maxPendingHandoffs) {
          throw new ApiFailure(
            503,
            "unavailable",
            "OAuth sign-in handoff capacity is temporarily full. Retry shortly.",
            {},
            15,
          );
        }
        if (normalizedIp) {
          let activeForIp = 0;
          for (const entry of pendingHandoffs.values()) {
            if (entry.clientIp === normalizedIp) activeForIp += 1;
          }
          if (activeForIp >= maxPendingPerIp) {
            throw new ApiFailure(
              429,
              "rate_limited",
              "Too many active OAuth sign-in handoffs from this address. Finish or wait for an existing sign-in to expire.",
              {},
              30,
            );
          }
        }
        pendingHandoffs.set(handoffId, {
          provider: spec.id,
          mode,
          pollTokenHash,
          clientIp: normalizedIp,
          expiresAtMs: currentMs + HANDOFF_TTL_MS,
          outcome: { status: "pending" },
        });
      }

      return {
        handoffId,
        state: `smx2.${mode}.${handoffId}`,
        pollToken,
        expiresIn: HANDOFF_TTL_SECONDS,
      };
    },

    async completeHandoff(providerId, handoffId, expectedMode, callback) {
      const spec = lookupProvider(providerId);
      if (!spec) {
        throw new ApiFailure(
          404,
          "not_found",
          `Unknown OAuth broker provider "${providerId}".`,
        );
      }
      if (!HANDOFF_ID.test(handoffId)) {
        throw new ApiFailure(
          400,
          "bad_request",
          "OAuth handoff state is invalid.",
        );
      }
      const currentMs = now();
      const nowDate = new Date(currentMs);

      const error = readString(callback.error)?.slice(0, 256);
      const errorDescription = readString(callback.errorDescription)?.slice(
        0,
        1024,
      );
      const code = readString(callback.code);
      const iss = readString(callback.iss)?.slice(0, 512);

      let nextStatus: "ready" | "error";
      let nextCode: string | null = null;
      let nextIss: string | null = null;
      let nextError: string | null = null;
      let nextErrorDescription: string | null = null;
      let ok: boolean;

      if (error) {
        nextStatus = "error";
        nextError = error;
        nextErrorDescription = errorDescription ?? null;
        ok = false;
      } else if (!code || code.length > 4096) {
        nextStatus = "error";
        nextError = "missing_code";
        nextErrorDescription = "Provider callback omitted authorization code.";
        ok = false;
      } else {
        nextStatus = "ready";
        nextCode = code;
        nextIss = iss ?? null;
        ok = true;
      }

      if (db) {
        const updated = await db
          .updateTable("oauth_broker_handoffs")
          .set({
            status: nextStatus,
            code: nextCode,
            iss: nextIss,
            error: nextError,
            error_description: nextErrorDescription,
          })
          .where("handoff_id", "=", handoffId)
          .where("provider", "=", spec.id)
          .where("mode", "=", expectedMode)
          .where("status", "=", "pending")
          .where("expires_at", ">", nowDate)
          .returning(["mode"])
          .executeTakeFirst();
        if (!updated) {
          const existing = await db
            .selectFrom("oauth_broker_handoffs")
            .select(["provider", "mode", "status", "expires_at"])
            .where("handoff_id", "=", handoffId)
            .executeTakeFirst();
          if (
            !existing ||
            existing.provider !== spec.id ||
            existing.expires_at <= nowDate
          ) {
            throw new ApiFailure(
              400,
              "bad_request",
              "OAuth handoff session is unknown or expired. Start sign-in again.",
            );
          }
          if (existing.mode !== expectedMode) {
            throw new ApiFailure(
              400,
              "bad_request",
              "OAuth handoff callback mode does not match the initiated session.",
            );
          }
          throw new ApiFailure(
            400,
            "bad_request",
            "This OAuth callback was already processed.",
          );
        }
        return {
          displayName: spec.displayName,
          provider: spec.id,
          mode: updated.mode,
          ok,
        };
      }

      pruneExpiredHandoffs(currentMs);
      const entry = pendingHandoffs.get(handoffId);
      if (!entry || entry.provider !== spec.id) {
        throw new ApiFailure(
          400,
          "bad_request",
          "OAuth handoff session is unknown or expired. Start sign-in again.",
        );
      }
      if (entry.mode !== expectedMode) {
        throw new ApiFailure(
          400,
          "bad_request",
          "OAuth handoff callback mode does not match the initiated session.",
        );
      }
      if (entry.outcome.status !== "pending") {
        throw new ApiFailure(
          400,
          "bad_request",
          "This OAuth callback was already processed.",
        );
      }
      entry.outcome =
        nextStatus === "ready" && nextCode !== null
          ? {
              status: "ready",
              code: nextCode,
              ...(nextIss !== null ? { iss: nextIss } : {}),
            }
          : {
              status: "error",
              error: nextError ?? "oauth_failed",
              ...(nextErrorDescription !== null
                ? { errorDescription: nextErrorDescription }
                : {}),
            };
      return {
        displayName: spec.displayName,
        provider: spec.id,
        mode: entry.mode,
        ok,
      };
    },

    async pollHandoff(providerId, handoffId, request) {
      const spec = lookupProvider(providerId);
      if (!spec) {
        throw new ApiFailure(
          404,
          "not_found",
          `Unknown OAuth broker provider "${providerId}".`,
        );
      }
      if (!HANDOFF_ID.test(handoffId)) {
        throw new ApiFailure(404, "not_found", "OAuth handoff not found.");
      }
      const currentMs = now();
      const nowDate = new Date(currentMs);
      const providedHash = hashPollToken(request.pollToken);

      if (db) {
        const row = await db
          .selectFrom("oauth_broker_handoffs")
          .select(["provider", "poll_token_sha256", "status", "expires_at"])
          .where("handoff_id", "=", handoffId)
          .executeTakeFirst();
        if (!row || row.provider !== spec.id || row.expires_at <= nowDate) {
          throw new ApiFailure(
            404,
            "not_found",
            "OAuth handoff session expired or was already consumed.",
          );
        }
        const storedHash = Buffer.from(row.poll_token_sha256);
        if (
          providedHash.length !== storedHash.length ||
          !timingSafeEqual(providedHash, storedHash)
        ) {
          throw new ApiFailure(
            401,
            "unauthorized",
            "Invalid OAuth handoff poll token.",
          );
        }
        if (row.status === "pending") {
          return { status: "pending" };
        }
        const consumed = await db
          .deleteFrom("oauth_broker_handoffs")
          .where("handoff_id", "=", handoffId)
          .where("provider", "=", spec.id)
          .where("status", "!=", "pending")
          .where("expires_at", ">", nowDate)
          .returning(["status", "code", "iss", "error", "error_description"])
          .executeTakeFirst();
        if (!consumed) {
          throw new ApiFailure(
            404,
            "not_found",
            "OAuth handoff session expired or was already consumed.",
          );
        }
        if (consumed.status === "ready" && consumed.code) {
          return {
            status: "ready",
            code: consumed.code,
            ...(consumed.iss ? { iss: consumed.iss } : {}),
          };
        }
        return {
          status: "error",
          error: consumed.error ?? "oauth_failed",
          ...(consumed.error_description
            ? { errorDescription: consumed.error_description }
            : {}),
        };
      }

      pruneExpiredHandoffs(currentMs);
      const entry = pendingHandoffs.get(handoffId);
      if (!entry || entry.provider !== spec.id) {
        throw new ApiFailure(
          404,
          "not_found",
          "OAuth handoff session expired or was already consumed.",
        );
      }
      if (
        providedHash.length !== entry.pollTokenHash.length ||
        !timingSafeEqual(providedHash, entry.pollTokenHash)
      ) {
        throw new ApiFailure(
          401,
          "unauthorized",
          "Invalid OAuth handoff poll token.",
        );
      }
      if (entry.outcome.status === "pending") {
        return { status: "pending" };
      }
      pendingHandoffs.delete(handoffId);
      if (entry.outcome.status === "ready") {
        return {
          status: "ready",
          code: entry.outcome.code,
          ...(entry.outcome.iss !== undefined
            ? { iss: entry.outcome.iss }
            : {}),
        };
      }
      return {
        status: "error",
        error: entry.outcome.error,
        ...(entry.outcome.errorDescription !== undefined
          ? { errorDescription: entry.outcome.errorDescription }
          : {}),
      };
    },

    async exchange(providerId, request, log) {
      const { spec, creds } = resolveConfigured(providerId);
      const expectedRedirect = callbackUrlFor(spec);
      if (request.redirectUri !== expectedRedirect) {
        throw new ApiFailure(
          400,
          "bad_request",
          `redirectUri must match ${expectedRedirect}.`,
        );
      }
      const fields: Record<string, string> = {
        grant_type: "authorization_code",
        code: request.code,
        code_verifier: request.codeVerifier,
        redirect_uri: expectedRedirect,
      };
      if (spec.sendResource && request.resource) {
        fields.resource = request.resource;
      }
      const response = await postForm(
        spec,
        creds,
        spec.tokenEndpoint,
        fields,
      ).catch((error: unknown) => {
        log.warn(
          { provider: spec.id, err: error },
          "failed to reach upstream OAuth token endpoint",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          `Could not reach ${spec.displayName} to finish sign-in. Try again.`,
        );
      });
      return parseTokenResponse(spec, response, log);
    },

    async refresh(providerId, request, log) {
      const { spec, creds } = resolveConfigured(providerId);
      const fields: Record<string, string> = {
        grant_type: "refresh_token",
        refresh_token: request.refreshToken,
      };
      if (spec.sendResource && request.resource) {
        fields.resource = request.resource;
      }
      if (request.scope) {
        fields.scope = request.scope;
      }
      const response = await postForm(
        spec,
        creds,
        spec.tokenEndpoint,
        fields,
      ).catch((error: unknown) => {
        log.warn(
          { provider: spec.id, err: error },
          "failed to reach upstream OAuth refresh endpoint",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          `Could not reach ${spec.displayName} to refresh sign-in. Try again.`,
        );
      });
      return parseTokenResponse(spec, response, log);
    },

    async revoke(providerId, request, log) {
      const { spec, creds } = resolveConfigured(providerId);
      if (!spec.revocationEndpoint) return;
      const fields: Record<string, string> = { token: request.token };
      if (request.tokenTypeHint) {
        fields.token_type_hint = request.tokenTypeHint;
      }
      const response = await postForm(
        spec,
        creds,
        spec.revocationEndpoint,
        fields,
      ).catch((error: unknown) => {
        log.warn(
          { provider: spec.id, err: error },
          "failed to reach upstream OAuth revocation endpoint",
        );
        return null;
      });
      if (response) await response.body?.cancel();
    },
  };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readString(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function readNonNegativeInt(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
    return Math.floor(value);
  }
  return undefined;
}
