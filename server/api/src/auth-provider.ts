import type {
  AccountProfile,
  AuthConfig,
  AuthProviderKind,
} from "@sikemux/protocol";
import type { Kysely } from "kysely";

import {
  endSessionInClerk,
  type ClerkBackend,
  type ClerkSession,
  type Person,
} from "./account/clerk.ts";
import { sweepClerk } from "./account/clerk-sweeper.ts";
import { clerkVerifier, type Verifier } from "./auth.ts";
import type { Tables } from "./db.ts";
import {
  clerkMacSignIn,
  type MacSignInExchange,
} from "./devices/mac-sign-in.ts";
import type { Logger } from "./log.ts";

/** Public authentication discovery payload served by GET /v1/auth/config. */
export type AuthDiscoveryConfig = AuthConfig;

/** Account profile fields supplied by the active identity directory. */
export type IdentityProfile = Omit<AccountProfile, "staff">;

/** A user session record tracked by the active authentication provider. */
export type AuthSession = ClerkSession;

/**
 * Identity directory abstraction backing account profiles, verified domains,
 * teammate names/avatars, and account deletion across Clerk or external providers.
 */
export interface IdentityDirectory {
  profile(userId: string): Promise<IdentityProfile | null>;
  people(userIds: readonly string[]): Promise<Map<string, Person>>;
  verifiedEmail(userId: string): Promise<string | null>;
  verifiedDomains(userId: string): Promise<string[]>;
  signUp(userId: string): Promise<Date | null>;
  deleteUser(userId: string): Promise<void>;
}

/**
 * Session revocation abstraction used when devices or accounts are removed.
 */
export interface SessionRevoker {
  sessions(userId: string): Promise<AuthSession[]>;
  revokeSession(sessionId: string): Promise<void>;
  /** Idempotent revocation that tolerates already-ended sessions when supported. */
  endSession?(sessionId: string): Promise<void>;
  /** Optional fast-path for local DB session stores (avoids N+1 loops). */
  revokeAllBefore?(
    userId: string,
    before: Date,
    exceptSessionId: string | null,
  ): Promise<number>;
}

/**
 * Thin MIT authentication provider seam. The default implementation uses Clerk;
 * additive extensions (such as sikemux-ee) can supply an OIDC provider without
 * forking server/api.
 */
export interface AuthProvider {
  readonly kind: AuthProviderKind;
  /** Public payload returned by GET /v1/auth/config. */
  discoveryConfig(): Promise<AuthDiscoveryConfig>;
  /** Verifies Authorization: Bearer <jwt> for HTTP and /v1/live + /v1/share sockets. */
  verifier: Verifier;
  /** Exchanges POST /v1/mac-sign-ins { code, codeVerifier, redirectUri } -> Bearer token. */
  macSignIn: MacSignInExchange;
  /** Profile, people names, verified domains, and account deletion. */
  directory: IdentityDirectory | null;
  /** Revokes live sessions on device/host removal. */
  sessions: SessionRevoker | null;
  /** Optional periodic sweeper (e.g. Clerk retry sweeper or OIDC expired session cleanup). */
  sweep?(db: Kysely<Tables>): Promise<void>;
}

export function clerkIdentityDirectory(clerk: ClerkBackend): IdentityDirectory {
  return {
    profile: (userId) => clerk.profile(userId),
    people: (userIds) => clerk.people([...userIds]),
    verifiedEmail: (userId) => clerk.verifiedEmail(userId),
    verifiedDomains: (userId) => clerk.verifiedDomains(userId),
    signUp: async (userId) => (await clerk.signUp(userId))?.createdAt ?? null,
    deleteUser: (userId) => clerk.deleteUser(userId),
  };
}

export function clerkSessionRevoker(clerk: ClerkBackend): SessionRevoker {
  return {
    sessions: (userId) => clerk.sessions(userId),
    revokeSession: (sessionId) => clerk.revokeSession(sessionId),
    endSession: (sessionId) => endSessionInClerk(clerk, sessionId),
  };
}

/** Ends a single session through either a SessionRevoker or a raw ClerkBackend. */
export async function endAuthSession(
  revoker: SessionRevoker | ClerkBackend,
  sessionId: string,
): Promise<void> {
  if ("sessionOver" in revoker) {
    await endSessionInClerk(revoker, sessionId);
    return;
  }
  if (revoker.endSession) {
    await revoker.endSession(sessionId);
    return;
  }
  await revoker.revokeSession(sessionId);
}

export function defaultClerkDiscoveryConfig(
  appOrigin: string,
  apiOrigin: string,
  options: {
    issuer?: string;
    macClientId?: string;
    publishableKey?: string | null;
  } = {},
): AuthDiscoveryConfig {
  const issuer = options.issuer ?? "https://clerk.sikemux.com";
  const macClientId = options.macClientId ?? "mac_client";
  return {
    provider: "clerk",
    apiOrigin,
    appOrigin,
    clerk: {
      issuer,
      ...(options.publishableKey
        ? { publishableKey: options.publishableKey }
        : {}),
      signInUrl: `${appOrigin}/sign-in`,
      macClientId,
      authorizeUrl: `${issuer}/oauth/authorize`,
      scopes: ["openid", "profile", "email"],
    },
  };
}

export interface ClerkAuthProviderOptions {
  apiOrigin: string;
  appOrigin: string;
  issuer: string;
  macClientId: string;
  publishableKey?: string | null;
  clerk: ClerkBackend | null;
  verifier?: Verifier;
  macSignIn?: MacSignInExchange;
  log?: Logger;
}

export function createClerkAuthProvider(
  options: ClerkAuthProviderOptions,
): AuthProvider {
  const {
    apiOrigin,
    appOrigin,
    issuer,
    macClientId,
    publishableKey,
    clerk,
    log,
  } = options;
  const discovery = defaultClerkDiscoveryConfig(appOrigin, apiOrigin, {
    issuer,
    macClientId,
    publishableKey: publishableKey ?? null,
  });
  return {
    kind: "clerk",
    discoveryConfig: () => Promise.resolve(discovery),
    verifier:
      options.verifier ??
      clerkVerifier({
        issuer,
        macClientId,
        authorizedParties: [appOrigin],
      }),
    macSignIn: options.macSignIn ?? clerkMacSignIn(issuer, macClientId),
    directory: clerk ? clerkIdentityDirectory(clerk) : null,
    sessions: clerk ? clerkSessionRevoker(clerk) : null,
    ...(clerk && log
      ? { sweep: (db: Kysely<Tables>) => sweepClerk(db, clerk, log) }
      : {}),
  };
}
