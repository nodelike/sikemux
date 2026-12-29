import { useEffect, useState, type MouseEvent } from "react";

import { stashPageKey } from "./auth/oidcPayload.ts";
import { config } from "./config.ts";
import { extraPages, isExtraReturnPath } from "./extensions.tsx";

export const DELETE_ACCOUNT = "/delete-account";
export const CONSENT = "/oauth-consent";
export const AUTH_CALLBACK = "/auth/callback";
export const HOST = "/host";
export const HOSTS = "/hosts";
export const APPS = "/hosts/apps";
export const CONNECTORS = "/connectors";
export const BILLING = "/billing";
export const PRICING = "/pricing";
/** Where a Mac sends someone to their org before it knows which. */
export const TEAM = "/team";
export const START = "/orgs/new";
export const JOIN = "/orgs/join";
export const PAY = "/pay";
export const WORK_ADDRESS = "/work-address";

/** The signed-in pages a sign-in can come back to. */
const PAGES = new Set([
  "/",
  CONNECTORS,
  HOSTS,
  APPS,
  BILLING,
  TEAM,
  START,
  PRICING,
  DELETE_ACCOUNT,
]);

export const ORG_PAGES = {
  people: "People & groups",
  policy: "Policies & approvals",
  billing: "Billing",
  "audit-log": "Audit log",
  settings: "Settings",
} as const;

export type OrgPage = keyof typeof ORG_PAGES;

/** Where links to pages that are now part of another one go. Released Macs open `repos`. */
const MOVED: Record<string, [OrgPage, ...string[]]> = {
  groups: ["people", "groups"],
  repos: ["policy"],
  domains: ["settings"],
  details: ["settings"],
};

/** An org's page, and the parts of the address under it: `orgPath(id, "people", "groups")`. */
export function orgPath(
  orgId: string,
  page: string = "people",
  ...under: string[]
): string {
  return ["/orgs", orgId, page, ...under].join("/");
}

export type OrgRoute = {
  id: string;
  page: string;
  under: string[];
  /** The address this one is now at. */
  moved?: string;
};

/** The org and the page of it a path names. */
export function orgRoute(path: string): OrgRoute | null {
  const [, id, page, rest = ""] =
    /^\/orgs\/([^/]+)\/([^/]+)((?:\/[^/]+)*)\/?$/.exec(path) ?? [];
  if (!id || !page) return null;
  const under = rest.split("/").filter(Boolean);
  const to = MOVED[page];
  if (to) {
    const [at, ...below] = to;
    return { id, page: at, under: below, moved: orgPath(id, ...to) };
  }
  return page in ORG_PAGES || extraPages.some((extra) => extra.page === page)
    ? { id, page, under }
    : null;
}

export function foldRoute(path: string): string | null {
  const [, id] = /^\/folds\/([^/]+)\/?$/.exec(path) ?? [];
  return id ?? null;
}

export const RETURN_KEY = "sikemux.returnTo";
export const SIGNED_UP_FOR_KEY = "sikemux.signedUpFor";
const SIGN_IN_PROBLEM_KEY = "sikemux.signInProblem";

export function noteSignInProblem(message: string) {
  sessionStorage.setItem(SIGN_IN_PROBLEM_KEY, message);
}

export function takeSignInProblem(): string | undefined {
  const message = sessionStorage.getItem(SIGN_IN_PROBLEM_KEY);
  if (message === null) return undefined;
  sessionStorage.removeItem(SIGN_IN_PROBLEM_KEY);
  return message;
}

/** Clerk's own host, which the publishable key carries base64-encoded with a trailing `$`. */
function clerkHost(publishableKey: string): string {
  const encoded = publishableKey.split("_")[2];
  if (!encoded) return "";
  try {
    return atob(encoded).replace(/\$$/, "");
  } catch {
    return "";
  }
}

const CLERK_HOST = clerkHost(config.clerkPublishableKey);

/**
 * Where Clerk asked to go back to after a sign-in started by an app, such as the Mac
 * signing in through the browser. Only Clerk's authorize page and this site's consent
 * page are followed.
 */
export function appReturn(search = location.search): string | null {
  const raw = new URLSearchParams(search).get("redirect_url");
  if (!raw) return null;
  try {
    const url = new URL(raw);
    const clerk =
      CLERK_HOST !== "" &&
      url.protocol === "https:" &&
      url.host === CLERK_HOST &&
      url.pathname.startsWith("/oauth/authorize");
    const consent = url.origin === location.origin && url.pathname === CONSENT;
    return clerk || consent ? url.href : null;
  } catch {
    return null;
  }
}

/** Lets a sign-in that leaves the page for an IdP come back to where it started, keeping `#key` tab-local. */
export function rememberReturn() {
  if (stashPageKey(location.pathname, location.hash)) {
    sessionStorage.setItem(RETURN_KEY, location.pathname + location.search);
    return;
  }
  sessionStorage.setItem(
    RETURN_KEY,
    location.pathname + location.search + location.hash,
  );
}

/** Validates a relative return path so OIDC callbacks never open-redirect off-origin. */
export function sanitizeReturnPath(raw: string | null | undefined): string {
  if (!raw || !raw.startsWith("/") || raw.startsWith("//")) return "/";
  if (isSharePath(raw) || isPagePath(raw)) return raw;
  const [path = "/", query = ""] = raw.split("?", 2);
  if (path === "/" && appReturn(`?${query}`)) return raw;
  if (
    path === CONSENT ||
    path === HOST ||
    path === JOIN ||
    raw.startsWith(`${JOIN}#`)
  )
    return raw;
  return PAGES.has(path) || orgRoute(path) || isExtraReturnPath(path)
    ? path
    : "/";
}

/** Notes, before a sign-in, what the person came to the page for, so a new account can be asked whether it is their first. */
export function noteSignUpReason(path = location.pathname) {
  const hint: "share" | "invite" | null =
    isSharePath(path) || isPagePath(path)
      ? "share"
      : path === JOIN && location.hash.length > 1
        ? "invite"
        : null;
  if (hint) sessionStorage.setItem(SIGNED_UP_FOR_KEY, hint);
}

/** A shared chat's page, which loads on its own rather than inside the account pages. */
export function isSharePath(path: string): boolean {
  return path.startsWith("/s/");
}

/** A shared page's page, which loads on its own too. */
export function isPagePath(path: string): boolean {
  return path.startsWith("/p/");
}

/** Where a sign-in that left the page should go back to, taken once, or null when none is under way. */
export function takeReturn(): string | null {
  const saved = sessionStorage.getItem(RETURN_KEY);
  if (saved === null) return null;
  sessionStorage.removeItem(RETURN_KEY);
  return sanitizeReturnPath(saved);
}

export function usePath() {
  const [path, setPath] = useState(location.pathname);

  useEffect(() => {
    const onPop = () => setPath(location.pathname);
    addEventListener("popstate", onPop);
    return () => removeEventListener("popstate", onPop);
  }, []);

  const go = (to: string, { replace = false } = {}) => {
    if (replace) history.replaceState(null, "", to);
    else history.pushState(null, "", to);
    setPath(location.pathname);
    scrollTo(0, 0);
  };

  /** An ordinary link that stays in the page, unless the person asked for a new tab. */
  const follow = (to: string) => (event: MouseEvent<HTMLAnchorElement>) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0)
      return;
    event.preventDefault();
    go(to);
  };

  return { path, go, follow };
}
