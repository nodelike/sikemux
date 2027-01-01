import {
  lazy,
  Suspense,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
} from "react";

import { Account } from "./Account.tsx";
import { useAppAuth, useAuthConfig } from "./auth/context.tsx";
import { OidcCallback } from "./auth/oidc.tsx";
import { restorePageKeyInTarget } from "./auth/oidcPayload.ts";
import { AccountDeleted, DELETE_INTRO } from "./DeleteAccount.tsx";
import {
  BrokenFoldLink,
  captureFoldLink,
  FoldWaiting,
  useFoldGate,
} from "./Fold.tsx";
import { Loading } from "./Frame.tsx";
import { HostApproval } from "./HostApproval.tsx";
import { Pay } from "./Pay.tsx";
import { SIGNED_IN, SignedIn } from "./SignedIn.tsx";
import {
  appReturn,
  AUTH_CALLBACK,
  CONSENT,
  DELETE_ACCOUNT,
  HOST,
  isPagePath,
  isRequestPath,
  isSharePath,
  PAY,
  takeReturn,
  usePath,
} from "./navigation.ts";
import { SignIn } from "./SignIn.tsx";
import { Toasts } from "./kit/index.ts";
import "./app.css";

const Consent = lazy(() =>
  import("./Consent.tsx").then(({ Consent }) => ({ default: Consent })),
);
const ClerkSsoCallback = lazy(() => import("./auth/clerkSsoCallback.tsx"));

/** The deleted page's address, carrying when the account is deleted for good so it survives signing out. */
function deletedPage(deletesAt?: string): string {
  return `${DELETE_ACCOUNT}?deleted${deletesAt ? `=${encodeURIComponent(deletesAt)}` : ""}`;
}

function deletesAtOf(search: string): string | undefined {
  const value = new URLSearchParams(search).get("deleted");
  return value && Number.isFinite(Date.parse(value)) ? value : undefined;
}

const INITIAL_FOLD_LINK = captureFoldLink();

/** Clerk leaves a nonzero `__client_uat` cookie once signed in, so the first paint can guess the right screen. */
const SIGNED_IN_BEFORE = /(?:^|;\s*)__client_uat(?:_\w+)?=[1-9]/.test(
  document.cookie,
);

export function App() {
  const authConfig = useAuthConfig();
  const { isLoaded, isSignedIn, signOut } = useAppAuth();
  const { path, go, follow } = usePath();
  const [brokenFold, setBrokenFold] = useState(
    INITIAL_FOLD_LINK === "missing_secret",
  );
  const [deleted, setDeleted] = useState<{ deletesAt?: string } | null>(null);
  const signingOut = useRef(false);
  const signedIn = isLoaded
    ? isSignedIn
    : authConfig.provider === "clerk" && SIGNED_IN_BEFORE;
  /** Reached from this page or from the account's live connection, so it may run twice. */
  const onDeleted = (deletesAt?: string) => {
    if (signingOut.current) return;
    signingOut.current = true;
    setDeleted({ deletesAt });
    go(deletedPage(deletesAt), { replace: true });
    signOut({ redirectUrl: deletedPage(deletesAt) }).catch(() => undefined);
  };

  const fold = useFoldGate(signedIn && isLoaded, onDeleted);
  const showDeleted =
    deleted !== null ||
    (path === DELETE_ACCOUNT &&
      new URLSearchParams(location.search).has("deleted") &&
      !signedIn);

  const shellShown =
    signedIn &&
    fold.open &&
    !showDeleted &&
    ![SIGNED_IN, CONSENT, HOST, PAY, "/sso-callback", AUTH_CALLBACK].includes(
      path,
    );

  useEffect(() => {
    if (shellShown) return;
    document.title = showDeleted
      ? "Account deleted · Sikemux"
      : path === "/sso-callback" || path === AUTH_CALLBACK
        ? "Signing in · Sikemux"
        : path === DELETE_ACCOUNT
          ? "Delete your account · Sikemux"
          : path === PAY
            ? "Checkout · Sikemux"
            : path === CONSENT || path === SIGNED_IN
              ? "Sign in on your computer · Sikemux"
              : path === HOST
                ? "Approve a host · Sikemux"
                : "Sign in · Sikemux";
  }, [path, showDeleted, shellShown]);

  const returnTo = (to: string) => {
    const resolved = restorePageKeyInTarget(to);
    if (
      isSharePath(resolved) ||
      isPagePath(resolved) ||
      isRequestPath(resolved)
    )
      location.replace(resolved);
    else go(resolved, { replace: true });
  };
  const afterSignIn = () => returnTo(takeReturn() ?? "/");

  /** Clerk skips the callback page when the provider signs the person in at once, landing here instead. */
  const resumeReturn = useEffectEvent(() => {
    const to = takeReturn();
    if (to) returnTo(to);
  });

  useEffect(() => {
    if (signedIn && path !== "/sso-callback" && path !== AUTH_CALLBACK)
      resumeReturn();
  }, [signedIn, path]);
  const appReturning =
    authConfig.provider === "clerk" && signedIn && fold.open
      ? appReturn()
      : null;

  useEffect(() => {
    if (appReturning && isLoaded) location.replace(appReturning);
  }, [appReturning, isLoaded]);

  return (
    <Toasts>
      {appReturning ? (
        <Loading />
      ) : brokenFold ? (
        <BrokenFoldLink onContinue={() => setBrokenFold(false)} />
      ) : showDeleted ? (
        <AccountDeleted
          deletesAt={deleted?.deletesAt ?? deletesAtOf(location.search)}
        />
      ) : path === AUTH_CALLBACK ? (
        <OidcCallback onBack={() => go("/", { replace: true })} />
      ) : path === "/sso-callback" && authConfig.provider === "clerk" ? (
        <Suspense fallback={<Loading />}>
          <ClerkSsoCallback done={afterSignIn} ready={isLoaded} />
        </Suspense>
      ) : signedIn && path !== SIGNED_IN && !fold.open ? (
        fold.screen
      ) : path === PAY ? (
        <Pay />
      ) : path === SIGNED_IN ? (
        <SignedIn />
      ) : path === CONSENT && authConfig.provider === "clerk" ? (
        signedIn ? (
          <Suspense fallback={<Loading />}>
            <Consent />
          </Suspense>
        ) : (
          <SignIn ready={isLoaded} />
        )
      ) : path === HOST ? (
        signedIn ? (
          <HostApproval />
        ) : (
          <SignIn ready={isLoaded} />
        )
      ) : signedIn ? (
        <Account
          ready={isLoaded}
          path={path}
          follow={follow}
          go={go}
          onDeleted={onDeleted}
        />
      ) : !isLoaded && authConfig.provider === "oidc" ? (
        <Loading />
      ) : (
        <SignIn
          ready={isLoaded}
          intro={path === DELETE_ACCOUNT ? DELETE_INTRO : undefined}
          notice={<FoldWaiting />}
        />
      )}
    </Toasts>
  );
}
