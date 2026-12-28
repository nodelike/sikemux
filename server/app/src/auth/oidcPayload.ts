import type { AppUser, OidcProviderKind } from "./context.tsx";

export type TokenPayload = {
  accessToken: string;
  expiresAtMs: number;
  sessionCreatedAt: Date | null;
  user: AppUser;
  returnTo: string | null;
};

function asString(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0
    ? value.trim()
    : null;
}

/** Validates a relative return path (`/...`, never `//...` or containing `\`). */
export function parseSafeReturnTo(value: unknown): string | null {
  const raw = asString(value);
  if (
    !raw ||
    !raw.startsWith("/") ||
    raw.startsWith("//") ||
    raw.includes("\\")
  )
    return null;
  return raw;
}

function parseExpiresAt(raw: Record<string, unknown>): number {
  if (typeof raw.expiresAt === "number" && Number.isFinite(raw.expiresAt)) {
    return raw.expiresAt > 1e12 ? raw.expiresAt : raw.expiresAt * 1000;
  }
  if (typeof raw.expiresAt === "string") {
    const parsed = Date.parse(raw.expiresAt);
    if (Number.isFinite(parsed)) return parsed;
  }
  if (typeof raw.expiresIn === "number" && Number.isFinite(raw.expiresIn)) {
    return Date.now() + raw.expiresIn * 1000;
  }
  return Date.now() + 14 * 60_000;
}

function parseOidcUser(
  raw: unknown,
  providerKind: OidcProviderKind,
  reload: () => Promise<void>,
): AppUser | null {
  if (typeof raw !== "object" || raw === null) return null;
  const user = raw as Record<string, unknown>;
  const id = asString(user.id) ?? asString(user.userId);
  if (!id) return null;
  const fullName =
    asString(user.fullName) ??
    asString(user.displayName) ??
    asString(user.name);
  const firstName =
    asString(user.firstName) ?? (fullName ? fullName.split(/\s+/)[0] : null);
  const email = asString(user.email);
  const imageUrl = asString(user.avatarUrl) ?? asString(user.imageUrl);
  return {
    id,
    fullName,
    firstName,
    username: asString(user.username),
    primaryEmailAddress: email ? { emailAddress: email } : null,
    imageUrl,
    hasImage: imageUrl !== null,
    externalProviders: [providerKind],
    reload,
  };
}

export function parseTokenPayload(
  raw: unknown,
  providerKind: OidcProviderKind,
  reload: () => Promise<void>,
): TokenPayload | null {
  if (typeof raw !== "object" || raw === null) return null;
  const body = raw as Record<string, unknown>;
  const accessToken = asString(body.accessToken);
  if (!accessToken) return null;
  const user = parseOidcUser(body.user, providerKind, reload);
  if (!user) return null;
  const createdRaw = asString(body.sessionCreatedAt) ?? asString(body.authTime);
  const createdMs = createdRaw ? Date.parse(createdRaw) : Number.NaN;
  return {
    accessToken,
    expiresAtMs: parseExpiresAt(body),
    sessionCreatedAt: Number.isFinite(createdMs) ? new Date(createdMs) : null,
    user,
    returnTo: parseSafeReturnTo(body.returnTo),
  };
}

/** Resolves where an OIDC web callback navigates after exchanging its one-time code. */
export function resolveCallbackReturnTo({
  callbackReturnTo,
  payloadReturnTo,
  storedReturnTo,
}: {
  callbackReturnTo: string | null;
  payloadReturnTo: string | null;
  storedReturnTo: string | null;
}): string {
  return (
    parseSafeReturnTo(callbackReturnTo) ??
    parseSafeReturnTo(payloadReturnTo) ??
    parseSafeReturnTo(storedReturnTo) ??
    "/"
  );
}
