import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { Gate, GateActions } from "../Frame.tsx";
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
import { buildJoinDeepLink } from "../joinLink.ts";
import {
  AUTH_CALLBACK,
  isPagePath,
  isRequestPath,
  isSharePath,
  JOIN,
  noteSignInProblem,
  noteSignUpReason,
  rememberReturn,
  sanitizeReturnPath,
  takeReturn,
  takeSignInProblem,
} from "../navigation.ts";
import { Btn, btnClass, Modal, Problem, Txt } from "../kit/index.ts";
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
import {
  buildOidcAuthorizeUrlWithBase,
  parseSafeReturnTo,
  parseTokenPayload,
  resolveCallbackReturnTo,
  restorePageKeyInTarget,
} from "./oidcPayload.ts";
import { OidcRefreshCoordinator } from "./oidcRefreshCoordinator.ts";

type OidcConfig = Extract<AuthConfig, { provider: "oidc" }>;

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
  return buildOidcAuthorizeUrlWithBase(oidc.authorizeUrl, location.href, {
    returnTo,
    prompt,
    sanitize: sanitizeReturnPath,
  });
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
  const returnTo = parseSafeReturnTo(
    queryParams.get("returnTo") ?? queryParams.get("return_to"),
  );
  if (location.hash || location.search) {
    history.replaceState(null, "", AUTH_CALLBACK);
  }
  return { code, error, returnTo };
}

function navigateAfterCallback(target: string) {
  const safe = restorePageKeyInTarget(sanitizeReturnPath(target));
  if (isSharePath(safe) || isPagePath(safe) || isRequestPath(safe)) {
    location.replace(safe);
    return;
  }
  history.replaceState(null, "", safe);
  dispatchEvent(new PopStateEvent("popstate"));
}

const REFRESH_FETCH_TIMEOUT_MS = 15_000;

function withTimeoutSignal(timeoutMs: number): {
  signal: AbortSignal | undefined;
  cleanup: () => void;
} {
  if (
    typeof AbortSignal !== "undefined" &&
    typeof AbortSignal.timeout === "function"
  ) {
    return {
      signal: AbortSignal.timeout(timeoutMs),
      cleanup: () => undefined,
    };
  }
  if (typeof AbortController !== "undefined") {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    return {
      signal: controller.signal,
      cleanup: () => clearTimeout(timer),
    };
  }
  return { signal: undefined, cleanup: () => undefined };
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

  const refreshRef = useRef<
    (options?: { skipCache?: boolean }) => Promise<string | null>
  >(async () => null);

  const reloadUser = useCallback(async () => {
    await refreshRef.current({ skipCache: true });
  }, []);

  const applyRawPayload = useCallback(
    (raw: unknown) => {
      const parsed = parseTokenPayload(
        raw,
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
      return parsed;
    },
    [authConfig.oidc.providerKind, clearSession, reloadUser],
  );

  const coordinatorRef = useRef<OidcRefreshCoordinator | null>(null);

  const getCoordinator = useCallback(() => {
    if (!coordinatorRef.current) {
      coordinatorRef.current = new OidcRefreshCoordinator({
        scopeKey: refreshUrl,
        refreshSkewMs: REFRESH_SKEW_MS,
        getCurrentToken: () => tokenRef.current,
        parsePayload: (raw) => {
          const parsed = parseTokenPayload(
            raw,
            authConfig.oidc.providerKind,
            reloadUser,
          );
          return parsed
            ? {
                accessToken: parsed.accessToken,
                expiresAtMs: parsed.expiresAtMs,
              }
            : null;
        },
        fetchRefresh: async () => {
          const { signal, cleanup } = withTimeoutSignal(
            REFRESH_FETCH_TIMEOUT_MS,
          );
          try {
            const response = await fetch(refreshUrl, {
              method: "POST",
              credentials: "include",
              headers: {
                accept: "application/json",
                "x-sikemux-auth": "1",
              },
              ...(signal ? { signal } : {}),
            });
            if (!response.ok) {
              return response.status === 401 || response.status === 403
                ? { kind: "unauthorized" }
                : { kind: "error" };
            }
            const raw: unknown = await response.json();
            const parsed = parseTokenPayload(
              raw,
              authConfig.oidc.providerKind,
              reloadUser,
            );
            if (!parsed) return { kind: "unauthorized" };
            return {
              kind: "ok",
              rawPayload: raw,
              accessToken: parsed.accessToken,
              expiresAtMs: parsed.expiresAtMs,
            };
          } catch {
            return { kind: "error" };
          } finally {
            cleanup();
          }
        },
        onAdoptPayload: (raw) => {
          applyRawPayload(raw);
        },
        onSignedOut: clearSession,
      });
    }
    return coordinatorRef.current;
  }, [
    applyRawPayload,
    authConfig.oidc.providerKind,
    clearSession,
    refreshUrl,
    reloadUser,
  ]);

  useEffect(() => {
    const coordinator = getCoordinator();
    return () => {
      coordinator.close();
      if (coordinatorRef.current === coordinator) {
        coordinatorRef.current = null;
      }
    };
  }, [getCoordinator]);

  const refreshSession = useCallback(
    (options?: { skipCache?: boolean }): Promise<string | null> =>
      getCoordinator().refresh(options),
    [getCoordinator],
  );

  useEffect(() => {
    refreshRef.current = refreshSession;
  }, [refreshSession]);

  useEffect(() => {
    if (bootstrapped.current) return;
    bootstrapped.current = true;
    const finish = () => setIsLoaded(true);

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
          const rawPayload: unknown = await response.json();
          const parsed = applyRawPayload(rawPayload);
          if (!parsed) {
            noteSignInProblem("Sign-in returned an incomplete session.");
            navigateAfterCallback("/");
            return;
          }
          getCoordinator().publishSession(rawPayload, parsed.expiresAtMs);
          const storedReturn = takeReturn();
          navigateAfterCallback(
            resolveCallbackReturnTo({
              callbackReturnTo: callback.returnTo,
              payloadReturnTo: parsed.returnTo,
              storedReturnTo: storedReturn,
            }),
          );
        } catch {
          noteSignInProblem("Can't reach Sikemux to finish signing in.");
          navigateAfterCallback("/");
        } finally {
          finish();
        }
      })();
      return;
    }

    void refreshSession().finally(finish);
  }, [applyRawPayload, exchangeUrl, getCoordinator, refreshSession]);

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
      return refreshSession({ skipCache: Boolean(options?.skipCache) });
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
      getCoordinator().broadcastSignOut();
      if (options?.redirectUrl) {
        location.assign(options.redirectUrl);
      }
    },
    [clearSession, getCoordinator, logoutUrl],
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
          <Modal
            title="Confirm it's you"
            onClose={reverify.cancel}
            foot={
              <>
                <Btn onClick={reverify.cancel}>Cancel</Btn>
                <Btn
                  primary
                  onClick={() => {
                    rememberReturn();
                    location.assign(
                      buildOidcAuthorizeUrl(authConfig.oidc, {
                        returnTo: location.pathname + location.search,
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
          </Modal>
        ) : null}
      </AppAuthContext.Provider>
    </AuthConfigContext.Provider>
  );
}

/** Waiting screen shown while `/auth/callback` finishes exchanging the one-time OIDC code. */
export function OidcCallback({ onBack }: { onBack: () => void }) {
  return (
    <Gate title="Signing you in…" waiting>
      <GateActions>
        <Txt onClick={onBack}>Back to sign in</Txt>
      </GateActions>
    </Gate>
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
        returnTo: location.pathname + location.search,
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

  return (
    <Gate title={title} lede={lede}>
      {notice}
      {inviteToken ? (
        <>
          <a
            className={btnClass({ primary: true, className: "wide" })}
            href={buildJoinDeepLink(inviteToken, authConfig.apiOrigin)}
          >
            Open in Sikemux
          </a>
          <div className="orl" role="separator">
            <span>or sign in on the web</span>
          </div>
        </>
      ) : null}
      <div className="ways">
        <Btn onClick={start} disabled={!ready || busy} busy={busy}>
          {busy ? null : oidcProviderMark(oidc.providerKind)}
          Continue with {oidc.label}
        </Btn>
      </div>
      <Problem>{problem}</Problem>
    </Gate>
  );
}
