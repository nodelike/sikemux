/** A shared chat's page, which loads on its own rather than inside the account pages. */
export function isSharePath(path: string): boolean {
  return path.startsWith("/s/");
}

/** A shared page's page, which loads on its own too. */
export function isPagePath(path: string): boolean {
  return path.startsWith("/p/");
}

/** An external request link's page (`/r/<token>`), which loads on its own too. */
export function isRequestPath(path: string): boolean {
  return path.startsWith("/r/");
}

/** Public/capability share routes where third-party telemetry (Sentry) must stay disabled. */
export function isAnonymousSharePath(path: string): boolean {
  return isPagePath(path) || isSharePath(path) || isRequestPath(path);
}

export interface SanitizeReturnPathDeps {
  appReturn: (search: string) => string | null;
  isAllowedPage: (path: string) => boolean;
  consent: string;
  host: string;
  join: string;
}

/** Validates a relative return path so OIDC callbacks never open-redirect off-origin. */
export function sanitizeReturnPathCore(
  raw: string | null | undefined,
  deps: SanitizeReturnPathDeps,
): string {
  if (
    !raw ||
    !raw.startsWith("/") ||
    raw.startsWith("//") ||
    raw.includes("\\")
  )
    return "/";
  if (isSharePath(raw) || isPagePath(raw) || isRequestPath(raw)) return raw;
  const [path = "/", query = ""] = raw.split("?", 2);
  if (path === "/" && deps.appReturn(`?${query}`)) return raw;
  if (
    path === deps.consent ||
    path === deps.host ||
    path === deps.join ||
    raw.startsWith(`${deps.join}#`)
  )
    return raw;
  return deps.isAllowedPage(path) ? path : "/";
}
