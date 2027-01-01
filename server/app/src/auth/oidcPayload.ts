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

export const PAGE_KEY_PREFIX = "sikemux.pageKey.";
export const PAGE_KEY_TTL_MS = 15 * 60_000;

export type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

function defaultSessionStorage(): StorageLike | null {
  return typeof sessionStorage !== "undefined" ? sessionStorage : null;
}

/** Strips any `#fragment` from a URL or relative path so secrets never enter HTTP requests. */
export function stripUrlFragment(raw: string): string {
  const hashIndex = raw.indexOf("#");
  return hashIndex === -1 ? raw : raw.slice(0, hashIndex);
}

/** Extracts `<id>` from a `/p/<id>` shared-page path (ignoring query and hash). */
export function pageIdFromPath(path: string): string | null {
  const pathname = stripUrlFragment(path).split("?", 1)[0] ?? "";
  return /^\/p\/([^/]+)\/?$/.exec(pathname)?.[1] ?? null;
}

/** Extracts `<token>` from a `/r/<token>` external-request path (ignoring query and hash). */
export function requestTokenFromPath(path: string): string | null {
  const pathname = stripUrlFragment(path).split("?", 1)[0] ?? "";
  return /^\/r\/([^/]+)\/?$/.exec(pathname)?.[1] ?? null;
}

function fragmentStashIdFromPath(path: string): string | null {
  const pageId = pageIdFromPath(path);
  if (pageId) return pageId;
  const requestToken = requestTokenFromPath(path);
  return requestToken ? `r:${requestToken}` : null;
}

export function pageKeyStorageKey(pageId: string): string {
  return `${PAGE_KEY_PREFIX}${pageId}`;
}

/**
 * Stashes a `/p/<id>` or `/r/<token>` URL's `#fragment` in tab-local `sessionStorage`
 * so E2EE decryption keys never leave the browser in OIDC/SSO redirects.
 */
export function stashPageKey(
  path: string,
  hash: string,
  storage: StorageLike | null = defaultSessionStorage(),
  now = Date.now(),
): boolean {
  const stashId = fragmentStashIdFromPath(path);
  const fragment = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!stashId || !fragment || !storage) return false;
  try {
    storage.setItem(
      pageKeyStorageKey(stashId),
      JSON.stringify({ key: fragment, expiresAt: now + PAGE_KEY_TTL_MS }),
    );
    return true;
  } catch {
    return false;
  }
}

/** Reads and immediately removes any stashed fragment for `/p/<pageId>`. */
export function takePageKey(
  pageId: string,
  storage: StorageLike | null = defaultSessionStorage(),
  now = Date.now(),
): string | null {
  if (!pageId || !storage) return null;
  const storageKey = pageKeyStorageKey(pageId);
  let raw: string | null;
  try {
    raw = storage.getItem(storageKey);
    if (raw === null) return null;
    storage.removeItem(storageKey);
  } catch {
    return null;
  }
  if (!raw) return null;
  if (raw.startsWith("{")) {
    try {
      const parsed = JSON.parse(raw) as {
        key?: unknown;
        expiresAt?: unknown;
      };
      if (typeof parsed.key !== "string" || !parsed.key) return null;
      if (
        typeof parsed.expiresAt === "number" &&
        Number.isFinite(parsed.expiresAt) &&
        parsed.expiresAt <= now
      ) {
        return null;
      }
      return parsed.key.replace(/^#/, "") || null;
    } catch {
      /* fall through to plain fragment */
    }
  }
  return raw.replace(/^#/, "") || null;
}

/** Reattaches a stashed `/p/<id>` or `/r/<token>` fragment onto a hash-free relative return target. */
export function restorePageKeyInTarget(
  target: string,
  storage: StorageLike | null = defaultSessionStorage(),
  now = Date.now(),
): string {
  const stashId = fragmentStashIdFromPath(target);
  if (!stashId) return target;
  if (target.includes("#")) {
    // Active target already carries a fragment; clear any stale stashed entry for this link.
    void takePageKey(stashId, storage, now);
    return target;
  }
  const fragment = takePageKey(stashId, storage, now);
  return fragment ? `${target}#${fragment}` : target;
}

/**
 * Restores any stashed `/p/<id>` or `/r/<token>` fragment into the browser URL via `history.replaceState`
 * (clearing `sessionStorage` immediately) and returns the resulting full href.
 */
export function restoreStashedPageKeyHref(
  loc: Pick<Location, "href" | "pathname" | "search" | "hash"> = location,
  hist: Pick<History, "replaceState"> = history,
  storage: StorageLike | null = defaultSessionStorage(),
  now = Date.now(),
): string {
  const stashId = fragmentStashIdFromPath(loc.pathname);
  if (!stashId) return loc.href;
  if (loc.hash.length > 1) {
    void takePageKey(stashId, storage, now);
    return loc.href;
  }
  const fragment = takePageKey(stashId, storage, now);
  if (!fragment) return loc.href;
  hist.replaceState(null, "", `${loc.pathname}${loc.search}#${fragment}`);
  const restored = new URL(loc.href);
  restored.hash = `#${fragment}`;
  return restored.toString();
}

/** Builds `/v1/auth/oidc/start` URL while strictly stripping any `#fragment` from `returnTo`. */
export function buildOidcAuthorizeUrlWithBase(
  authorizeUrl: string,
  baseHref: string,
  {
    returnTo,
    prompt,
    sanitize = (raw: string) => parseSafeReturnTo(raw) ?? "/",
  }: {
    returnTo?: string;
    prompt?: "login";
    sanitize?: (raw: string) => string;
  } = {},
): string {
  const url = new URL(authorizeUrl, baseHref);
  url.hash = "";
  url.searchParams.set("flow", "web");
  if (returnTo) {
    const hashFree = stripUrlFragment(sanitize(stripUrlFragment(returnTo)));
    url.searchParams.set("returnTo", hashFree);
  }
  if (prompt) url.searchParams.set("prompt", prompt);
  return url.toString();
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
  const serverTarget =
    parseSafeReturnTo(callbackReturnTo) ?? parseSafeReturnTo(payloadReturnTo);
  const storedTarget = parseSafeReturnTo(storedReturnTo);
  if (serverTarget) {
    if (
      !serverTarget.includes("#") &&
      storedTarget &&
      storedTarget.includes("#") &&
      stripUrlFragment(storedTarget) === serverTarget
    ) {
      return storedTarget;
    }
    return serverTarget;
  }
  return storedTarget ?? "/";
}
