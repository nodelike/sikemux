import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { Gate } from "../Frame.tsx";
import "../gate.css";
import {
  AwsMark,
  GoogleMark,
  KeycloakMark,
  MicrosoftMark,
  OidcMark,
  OktaMark,
} from "../icons.tsx";
import { useInviteOrg } from "../invite.ts";
import { brandMark, iconMark } from "../marks.ts";
import {
  AUTH_CALLBACK,
  DELETE_ACCOUNT,
  HOST,
  isPagePath,
  isSharePath,
  JOIN,
  noteSignInProblem,
  noteSignUpReason,
  rememberReturn,
  sanitizeReturnPath,
  takeReturn,
  takeSignInProblem,
} from "../navigation.ts";
import { Btn, btnClass, Dialog, Hero, Problem, Txt } from "../ui.tsx";
import {
  AppAuthContext,
  AuthConfigContext,
  useAuthConfig,
  type AppAuthValue,
  type AppUser,
  type AuthConfig,
  type GetTokenOptions,
  type OidcAuthConfig,
  type OidcProviderKind,
} from "./context.tsx";

type OidcConfig = Extract<AuthConfig, { provider: "oidc" }>;

type TokenPayload = {
  accessToken: string;
  expiresAtMs: number;
  sessionCreatedAt: Date | null;
  user: AppUser;
};

type ReverifyPrompt = {
  cancel: () => void;
};

const REFRESH_SKEW_MS = 60_000;

export function oidcProviderMark(kind: OidcProviderKind): ReactNode {
  switch (kind) {
    case "microsoft":
      return <MicrosoftMark />;
    case "google":
      return <GoogleMark />;
    case "okta":
      return <OktaMark />;
    case "aws_idc":
      return <AwsMark />;
    case "keycloak":
      return <KeycloakMark />;
    default:
      return <OidcMark />;
  }
}

export function buildOidcAuthorizeUrl(
  oidc: OidcAuthConfig,
  { returnTo, prompt }: { returnTo?: string; prompt?: "login" } = {},
): string {
  const url = new URL(oidc.authorizeUrl, location.href);
  url.searchParams.set("flow", "web");
  if (returnTo) url.searchParams.set("returnTo", sanitizeReturnPath(returnTo));
  if (prompt) url.searchParams.set("prompt", prompt);
  return url.toString();
}

function asString(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0
    ? value.trim()
    : null;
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

function parseTokenPayload(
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
  };
}

/** Captures and scrubs the one-time OIDC callback code from the URL fragment/query immediately. */
function captureCallbackParams(): {
  code: string | null;
  error: string | null;
  returnTo: string | null;
} | null {
  if (location.pathname !== AUTH_CALLBACK) return null;
  const hashParams = new URLSearchParams(location.hash.replace(/^#/, ""));
  const queryParams = new URLSearchParams(location.search);
  const code = hashParams.get("code") ?? queryParams.get("code");
  const error =
    hashParams.get("error_description") ??
    queryParams.get("error_description") ??
    hashParams.get("error") ??
    queryParams.get("error");
  const returnTo = queryParams.get("returnTo") ?? queryParams.get("return_to");
  if (location.hash || location.search) {
    history.replaceState(null, "", AUTH_CALLBACK);
  }
  return { code, error, returnTo };
}

function navigateAfterCallback(target: string) {
  const safe = sanitizeReturnPath(target);
  if (isSharePath(safe) || isPagePath(safe)) {
    location.replace(safe);
    return;
  }
  history.replaceState(null, "", safe);
  dispatchEvent(new PopStateEvent("popstate"));
}

/**
 * Runtime OIDC auth provider backed by the server's BFF endpoints:
 * - In-memory access JWT (never persisted to Web Storage)
 * - HttpOnly refresh cookie (`credentials: "include"` + `X-Sikemux-Auth: 1`)
 * - Zero Clerk scripts or network calls
 */
export function OidcAuthProvider({
  authConfig,
  children,
}: {
  authConfig: OidcConfig;
  children: ReactNode;
}) {
  const [isLoaded, setIsLoaded] = useState(false);
  const [user, setUser] = useState<AppUser | null>(null);
  const [sessionCreatedAt, setSessionCreatedAt] = useState<Date | null>(null);
  const [reverify, setReverify] = useState<ReverifyPrompt | null>(null);
  const tokenRef = useRef<{ token: string; expiresAtMs: number } | null>(null);
  const refreshInFlight = useRef<Promise<string | null> | null>(null);
  const bootstrapped = useRef(false);

  const exchangeUrl =
    authConfig.oidc.exchangeUrl ??
    `${authConfig.apiOrigin}/v1/auth/oidc/exchange`;
  const refreshUrl =
    authConfig.oidc.refreshUrl ??
    `${authConfig.apiOrigin}/v1/auth/oidc/refresh`;
  const logoutUrl =
    authConfig.oidc.logoutUrl ?? `${authConfig.apiOrigin}/v1/auth/oidc/logout`;

  const clearSession = useCallback(() => {
    tokenRef.current = null;
    setUser(null);
    setSessionCreatedAt(null);
  }, []);

  const refreshRef = useRef<() => Promise<string | null>>(async () => null);

  const reloadUser = useCallback(async () => {
    await refreshRef.current();
  }, []);

  const refreshSession = useCallback(async (): Promise<string | null> => {
    if (refreshInFlight.current) return refreshInFlight.current;
    const work = (async (): Promise<string | null> => {
      try {
        const response = await fetch(refreshUrl, {
          method: "POST",
          credentials: "include",
          headers: {
            accept: "application/json",
            "x-sikemux-auth": "1",
          },
        });
        if (!response.ok) {
          if (response.status === 401 || response.status === 403)
            clearSession();
          return null;
        }
        const parsed = parseTokenPayload(
          await response.json(),
          authConfig.oidc.providerKind,
          reloadUser,
        );
        if (!parsed) {
          clearSession();
          return null;
        }
        tokenRef.current = {
          token: parsed.accessToken,
          expiresAtMs: parsed.expiresAtMs,
        };
        setUser(parsed.user);
        setSessionCreatedAt(parsed.sessionCreatedAt);
        return parsed.accessToken;
      } catch {
        return null;
      } finally {
        refreshInFlight.current = null;
      }
    })();
    refreshInFlight.current = work;
    return work;
  }, [authConfig.oidc.providerKind, clearSession, refreshUrl, reloadUser]);

  useEffect(() => {
    refreshRef.current = refreshSession;
  }, [refreshSession]);

  useEffect(() => {
    if (bootstrapped.current) return;
    bootstrapped.current = true;
    let active = true;

    const finish = () => {
      if (active) setIsLoaded(true);
    };

    const callback = captureCallbackParams();
    if (callback) {
      if (callback.error) {
        noteSignInProblem(callback.error);
        navigateAfterCallback("/");
        finish();
        return;
      }
      if (!callback.code) {
        noteSignInProblem("Sign-in did not return a code. Try again.");
        navigateAfterCallback("/");
        finish();
        return;
      }
      void (async () => {
        try {
          const response = await fetch(exchangeUrl, {
            method: "POST",
            credentials: "include",
            headers: {
              "content-type": "application/json",
              accept: "application/json",
              "x-sikemux-auth": "1",
            },
            body: JSON.stringify({ code: callback.code }),
          });
          if (!response.ok) {
            const detail = (await response.json().catch(() => null)) as {
              message?: string;
            } | null;
            noteSignInProblem(
              detail?.message ?? "Sign-in could not be completed. Try again.",
            );
            navigateAfterCallback("/");
            return;
          }
          const parsed = parseTokenPayload(
            await response.json(),
            authConfig.oidc.providerKind,
            async () => {
              await refreshSession();
            },
          );
          if (!parsed) {
            noteSignInProblem("Sign-in returned an incomplete session.");
            navigateAfterCallback("/");
            return;
          }
          if (!active) return;
          tokenRef.current = {
            token: parsed.accessToken,
            expiresAtMs: parsed.expiresAtMs,
          };
          setUser(parsed.user);
          setSessionCreatedAt(parsed.sessionCreatedAt);
          navigateAfterCallback(callback.returnTo ?? takeReturn() ?? "/");
        } catch {
          noteSignInProblem("Can't reach Sikemux to finish signing in.");
          navigateAfterCallback("/");
        } finally {
          finish();
        }
      })();
      return () => {
        active = false;
      };
    }

    void refreshSession().finally(finish);
    return () => {
      active = false;
    };
  }, [authConfig.oidc.providerKind, exchangeUrl, refreshSession]);

  const getToken = useCallback(
    async (options?: GetTokenOptions): Promise<string | null> => {
      const current = tokenRef.current;
      if (
        !options?.skipCache &&
        current &&
        current.expiresAtMs - Date.now() > REFRESH_SKEW_MS
      ) {
        return current.token;
      }
      return refreshSession();
    },
    [refreshSession],
  );

  const signOut = useCallback(
    async (options?: { redirectUrl?: string }) => {
      try {
        await fetch(logoutUrl, {
          method: "POST",
          credentials: "include",
          headers: { "x-sikemux-auth": "1" },
        });
      } catch {
        /* local state clears even if the network fails */
      }
      clearSession();
      if (options?.redirectUrl) {
        location.assign(options.redirectUrl);
      }
    },
    [clearSession, logoutUrl],
  );

  const requestReverification = useCallback(async () => {
    await new Promise<void>((_resolve, reject) => {
      setReverify({
        cancel: () => {
          setReverify(null);
          const error = new Error("Reverification cancelled") as Error & {
            code: string;
          };
          error.code = "reverification_cancelled";
          reject(error);
        },
      });
    });
  }, []);

  const value = useMemo<AppAuthValue>(
    () => ({
      provider: "oidc",
      isLoaded,
      isSignedIn: user !== null,
      userId: user?.id ?? null,
      user,
      sessionCreatedAt,
      getToken,
      signOut,
      requestReverification,
    }),
    [
      getToken,
      isLoaded,
      requestReverification,
      sessionCreatedAt,
      signOut,
      user,
    ],
  );

  return (
    <AuthConfigContext.Provider value={authConfig}>
      <AppAuthContext.Provider value={value}>
        {children}
        {reverify ? (
          <Dialog
            title="Confirm it's you"
            onClose={reverify.cancel}
            foot={
              <>
                <Btn quiet onClick={reverify.cancel}>
                  Cancel
                </Btn>
                <Btn
                  onClick={() => {
                    rememberReturn();
                    location.assign(
                      buildOidcAuthorizeUrl(authConfig.oidc, {
                        returnTo:
                          location.pathname + location.search + location.hash,
                        prompt: "login",
                      }),
                    );
                  }}
                >
                  {oidcProviderMark(authConfig.oidc.providerKind)}
                  Continue with {authConfig.oidc.label}
                </Btn>
              </>
            }
          >
            <p>
              This needs a recent sign-in. Confirm your identity with{" "}
              {authConfig.oidc.label} and you will return right here.
            </p>
          </Dialog>
        ) : null}
      </AppAuthContext.Provider>
    </AuthConfigContext.Provider>
  );
}

/** Waiting screen shown while `/auth/callback` finishes exchanging the one-time OIDC code. */
export function OidcCallback({ onBack }: { onBack: () => void }) {
  return (
    <Hero title="Signing you in…" mark={brandMark} scene="sign" tone="waiting">
      <div className="do">
        <div>
          <Txt onClick={onBack}>Back to sign in</Txt>
        </div>
      </div>
    </Hero>
  );
}

/** Sign-in screen in Direct OIDC mode: one clean button redirecting to the BFF authorize endpoint. */
export function OidcSignIn({
  ready,
  intro,
  notice,
}: {
  ready: boolean;
  intro?: { title: string; lede: ReactNode };
  notice?: ReactNode;
}) {
  const authConfig = useAuthConfig();
  const [busy, setBusy] = useState(false);
  const [problem] = useState<string | undefined>(() => takeSignInProblem());
  const [inviteToken] = useState(() =>
    location.pathname === JOIN ? location.hash.slice(1) : "",
  );
  const joining = useInviteOrg(inviteToken);

  useEffect(() => noteSignUpReason(), []);

  if (authConfig.provider !== "oidc") return null;
  const { oidc } = authConfig;

  const start = () => {
    if (busy) return;
    setBusy(true);
    rememberReturn();
    location.assign(
      buildOidcAuthorizeUrl(oidc, {
        returnTo: location.pathname + location.search + location.hash,
      }),
    );
  };

  const title =
    intro?.title ??
    (joining ? `Sign in to join ${joining}` : "Sign in to Sikemux");
  const lede =
    joining && !intro ? (
      <>
        Open in the Sikemux app to add {joining} to your Mac, or sign in here
        with {oidc.label}.
      </>
    ) : (
      (intro?.lede ?? `Sign in with your ${oidc.label} account.`)
    );

  const mark =
    location.pathname === DELETE_ACCOUNT
      ? iconMark("warning")
      : location.pathname === HOST
        ? iconMark("laptop")
        : brandMark;

  return (
    <Gate
      title={title}
      lede={lede}
      mark={mark}
      scene={joining ? "blue" : location.pathname === HOST ? "teal" : "sign"}
      tone={busy ? "waiting" : problem ? "failed" : undefined}
    >
      {notice}
      {inviteToken ? (
        <>
          <a
            className={btnClass({ className: "wide" })}
            href={`sikemux://join#${inviteToken}`}
          >
            Open in Sikemux
          </a>
          <div className="orl" role="separator">
            <span>or sign in on the web</span>
          </div>
        </>
      ) : null}
      <div className="ways">
        <Btn
          quiet={Boolean(inviteToken) && !busy}
          onClick={start}
          disabled={!ready || busy}
          busy={busy}
        >
          {busy ? null : oidcProviderMark(oidc.providerKind)}
          Continue with {oidc.label}
        </Btn>
      </div>
      <Problem>{problem}</Problem>
    </Gate>
  );
}
