import type {
  OauthBrokerConfig,
  OauthBrokerExchangeRequest,
  OauthBrokerRefreshRequest,
  OauthBrokerRevokeRequest,
  OauthBrokerTokens,
  OauthParam,
} from "@sikemux/protocol";

import { ApiFailure } from "../http.ts";
import type { Logger } from "../log.ts";

const TIMEOUT_MS = 10_000;
const LOOPBACK_STATE = /^smx1\.(\d{4,5})\.([A-Za-z0-9_-]{16,128})$/;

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
      "Calendars.ReadWrite",
      "Files.ReadWrite",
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

export interface OauthBroker {
  config(providerId: string): OauthBrokerConfig;
  redirectUri(providerId: string): string;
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

export function createOauthBroker(
  settings: OauthBrokerSettings,
  apiOrigin: string,
  fetcher: Fetch = fetch,
): OauthBroker {
  const baseOrigin = apiOrigin.replace(/\/+$/, "");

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
