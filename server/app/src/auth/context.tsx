import { createContext, useContext } from "react";

import { config } from "../config.ts";

export type OidcProviderKind =
  "microsoft" | "google" | "okta" | "aws_idc" | "keycloak" | "oidc";

export type ClerkAuthConfig = {
  issuer: string;
  publishableKey?: string;
  macClientId?: string;
  authorizeUrl?: string;
  scopes?: string;
};

export type OidcAuthConfig = {
  providerKind: OidcProviderKind;
  label: string;
  icon?: string;
  issuer?: string;
  clientId?: string;
  authorizationEndpoint?: string;
  tokenEndpoint?: string;
  scopes?: string;
  authorizeUrl: string;
  exchangeUrl?: string;
  refreshUrl?: string;
  logoutUrl?: string;
  pkceRequired?: boolean;
};

export type AuthConfig =
  | {
      provider: "clerk";
      apiOrigin: string;
      appOrigin: string;
      clerk: ClerkAuthConfig;
    }
  | {
      provider: "oidc";
      apiOrigin: string;
      appOrigin: string;
      oidc: OidcAuthConfig;
    };

export type AppUser = {
  id: string;
  fullName: string | null;
  firstName: string | null;
  username: string | null;
  primaryEmailAddress: { emailAddress: string } | null;
  imageUrl: string | null;
  hasImage: boolean;
  /** External provider keys (e.g. "google", "microsoft") for display. */
  externalProviders: readonly string[];
  reload: () => Promise<void>;
};

export type ReverificationLevel =
  "first_factor" | "second_factor" | "multi_factor";

export type GetTokenOptions = { skipCache?: boolean };
export type GetToken = (options?: GetTokenOptions) => Promise<string | null>;

export type AppAuthValue = {
  provider: "clerk" | "oidc";
  isLoaded: boolean;
  isSignedIn: boolean;
  userId: string | null;
  user: AppUser | null;
  sessionCreatedAt: Date | null;
  getToken: GetToken;
  signOut: (options?: { redirectUrl?: string }) => Promise<void>;
  requestReverification: (level?: ReverificationLevel) => Promise<void>;
};

const OIDC_KINDS = new Set<string>([
  "microsoft",
  "google",
  "okta",
  "aws_idc",
  "keycloak",
  "oidc",
]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function asString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0
    ? value.trim()
    : undefined;
}

function defaultLabel(kind: OidcProviderKind): string {
  switch (kind) {
    case "microsoft":
      return "Microsoft";
    case "google":
      return "Google";
    case "okta":
      return "Okta";
    case "aws_idc":
      return "AWS";
    case "keycloak":
      return "Keycloak";
    default:
      return "SSO";
  }
}

/** Parses a `GET /v1/auth/config` payload into a strict discriminated union. */
export function parseAuthConfig(
  raw: unknown,
  fallbackApiOrigin: string,
  fallbackAppOrigin: string,
): AuthConfig | null {
  if (!isRecord(raw)) return null;
  const apiOrigin = (asString(raw.apiOrigin) ?? fallbackApiOrigin).replace(
    /\/+$/,
    "",
  );
  const appOrigin = (asString(raw.appOrigin) ?? fallbackAppOrigin).replace(
    /\/+$/,
    "",
  );

  if (raw.provider === "oidc" && isRecord(raw.oidc)) {
    const authorizeUrl = asString(raw.oidc.authorizeUrl);
    if (!authorizeUrl) return null;
    const rawKind = asString(raw.oidc.providerKind) ?? "oidc";
    const providerKind: OidcProviderKind = OIDC_KINDS.has(rawKind)
      ? (rawKind as OidcProviderKind)
      : "oidc";
    return {
      provider: "oidc",
      apiOrigin,
      appOrigin,
      oidc: {
        providerKind,
        label: asString(raw.oidc.label) ?? defaultLabel(providerKind),
        icon: asString(raw.oidc.icon),
        issuer: asString(raw.oidc.issuer),
        clientId: asString(raw.oidc.clientId),
        authorizationEndpoint: asString(raw.oidc.authorizationEndpoint),
        tokenEndpoint: asString(raw.oidc.tokenEndpoint),
        scopes: asString(raw.oidc.scopes),
        authorizeUrl,
        exchangeUrl:
          asString(raw.oidc.exchangeUrl) ??
          `${apiOrigin}/v1/auth/oidc/exchange`,
        refreshUrl:
          asString(raw.oidc.refreshUrl) ?? `${apiOrigin}/v1/auth/oidc/refresh`,
        logoutUrl:
          asString(raw.oidc.logoutUrl) ?? `${apiOrigin}/v1/auth/oidc/logout`,
        pkceRequired:
          typeof raw.oidc.pkceRequired === "boolean"
            ? raw.oidc.pkceRequired
            : true,
      },
    };
  }

  if (raw.provider === "clerk") {
    const clerk = isRecord(raw.clerk) ? raw.clerk : {};
    return {
      provider: "clerk",
      apiOrigin,
      appOrigin,
      clerk: {
        issuer: asString(clerk.issuer) ?? "",
        publishableKey: asString(clerk.publishableKey),
        macClientId: asString(clerk.macClientId),
        authorizeUrl: asString(clerk.authorizeUrl),
        scopes: asString(clerk.scopes),
      },
    };
  }

  return null;
}

/**
 * Fetches runtime auth configuration from `GET <apiOrigin>/v1/auth/config` before mounting
 * any auth provider so OIDC deployments never download or contact Clerk.
 */
export async function fetchAuthConfig(
  apiOrigin = config.apiUrl,
): Promise<AuthConfig> {
  const origin = apiOrigin.replace(/\/+$/, "");
  const fallbackAppOrigin =
    typeof location !== "undefined" ? location.origin : origin;
  const fallbackClerk: AuthConfig = {
    provider: "clerk",
    apiOrigin: origin,
    appOrigin: fallbackAppOrigin,
    clerk: {
      issuer: "",
      publishableKey: config.clerkPublishableKey,
    },
  };

  try {
    const response = await fetch(`${origin}/v1/auth/config`, {
      cache: "no-store",
      headers: { accept: "application/json" },
    });
    if (!response.ok) return fallbackClerk;
    const parsed = parseAuthConfig(
      await response.json(),
      origin,
      fallbackAppOrigin,
    );
    return parsed ?? fallbackClerk;
  } catch {
    return fallbackClerk;
  }
}

export const AuthConfigContext = createContext<AuthConfig | null>(null);
export const AppAuthContext = createContext<AppAuthValue | null>(null);

export function useAuthConfig(): AuthConfig {
  const value = useContext(AuthConfigContext);
  if (!value) throw new Error("useAuthConfig must be used inside AuthProvider");
  return value;
}

export function useAppAuth(): AppAuthValue {
  const value = useContext(AppAuthContext);
  if (!value) throw new Error("useAppAuth must be used inside AuthProvider");
  return value;
}

export function useAppUser(): {
  user: AppUser | null;
  isLoaded: boolean;
  isSignedIn: boolean;
} {
  const { user, isLoaded, isSignedIn } = useAppAuth();
  return { user, isLoaded, isSignedIn };
}
