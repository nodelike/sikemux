import {
  HandleSSOCallback,
  useAuth,
  useClerk,
  useSignIn,
  useSignUp,
} from "@clerk/react";
import { explain, ssoNext } from "./shared/account/account";
import { useEffect, useEffectEvent, useRef, useState } from "react";

import { Account } from "./Account.tsx";
import { Consent } from "./Consent.tsx";
import { AccountDeleted, DELETE_INTRO } from "./DeleteAccount.tsx";
import {
  BrokenFoldLink,
  captureFoldLink,
  FoldWaiting,
  useFoldGate,
} from "./Fold.tsx";
import { Field } from "./Field.tsx";
import { Loading } from "./Frame.tsx";
import { HostApproval } from "./HostApproval.tsx";
import { brandMark } from "./marks.ts";
import { Pay } from "./Pay.tsx";
import { SIGNED_IN, SignedIn } from "./SignedIn.tsx";
import {
  appReturn,
  CONSENT,
  DELETE_ACCOUNT,
  HOST,
  isPagePath,
  isSharePath,
  noteSignInProblem,
  PAY,
  takeReturn,
  usePath,
} from "./navigation.ts";
import { SignIn, UNSUPPORTED_SIGN_IN } from "./SignIn.tsx";
import { Hero, Toasts, Txt } from "./ui.tsx";
import "./app.css";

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
  const { isLoaded, isSignedIn } = useAuth();
  const { signOut } = useClerk();
  const { path, go, follow } = usePath();
  const [brokenFold, setBrokenFold] = useState(
    INITIAL_FOLD_LINK === "missing_secret",
  );
  const [deleted, setDeleted] = useState<{ deletesAt?: string } | null>(null);
  const signingOut = useRef(false);
  const signedIn = isLoaded ? isSignedIn : SIGNED_IN_BEFORE;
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
    ![SIGNED_IN, CONSENT, HOST, PAY, "/sso-callback"].includes(path);

  useEffect(() => {
    if (shellShown) return;
    document.title = showDeleted
      ? "Account deleted · Sikemux"
      : path === "/sso-callback"
        ? "Signing in · Sikemux"
        : path === DELETE_ACCOUNT
          ? "Delete your account · Sikemux"
          : path === PAY
            ? "Checkout · Sikemux"
            : path === CONSENT || path === SIGNED_IN
              ? "Sign in on your computer · Sikemux"
              : path === HOST
                ? "Add a host · Sikemux"
                : "Sign in · Sikemux";
  }, [path, showDeleted, shellShown]);

  const returnTo = (to: string) => {
    if (isSharePath(to) || isPagePath(to)) location.replace(to);
    else go(to, { replace: true });
  };
  const afterSignIn = () => returnTo(takeReturn() ?? "/");

  /** Clerk skips the callback page when the provider signs the person in at once, landing here instead. */
  const resumeReturn = useEffectEvent(() => {
    const to = takeReturn();
    if (to) returnTo(to);
  });

  useEffect(() => {
    if (signedIn && path !== "/sso-callback") resumeReturn();
  }, [signedIn, path]);
  const appReturning = signedIn && fold.open ? appReturn() : null;

  useEffect(() => {
    if (appReturning && isLoaded) location.replace(appReturning);
  }, [appReturning, isLoaded]);

  return (
    <Field>
      <Toasts>
        {appReturning ? (
          <Loading />
        ) : brokenFold ? (
          <BrokenFoldLink onContinue={() => setBrokenFold(false)} />
        ) : showDeleted ? (
          <AccountDeleted
            deletesAt={deleted?.deletesAt ?? deletesAtOf(location.search)}
          />
        ) : path === "/sso-callback" ? (
          <SsoCallback done={afterSignIn} ready={isLoaded} />
        ) : signedIn && path !== SIGNED_IN && !fold.open ? (
          fold.screen
        ) : path === PAY ? (
          <Pay />
        ) : path === SIGNED_IN ? (
          <SignedIn />
        ) : path === CONSENT ? (
          signedIn ? (
            <Consent />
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
        ) : (
          <SignIn
            ready={isLoaded}
            intro={path === DELETE_ACCOUNT ? DELETE_INTRO : undefined}
            notice={<FoldWaiting />}
          />
        )}
      </Toasts>
    </Field>
  );
}

/** A new account may first ask the person to prove they're human, in the widget Clerk draws inside the callback. */
function SsoCallback({ done, ready }: { done: () => void; ready: boolean }) {
  const { signIn, errors: signInErrors } = useSignIn();
  const { signUp, errors: signUpErrors } = useSignUp();
  const [handoff, setHandoff] = useState<"signIn" | "signUp">();
  const [resume, setResume] = useState<{
    purpose: "verify" | "trust";
    email: string;
  }>();
  const started = useRef(false);

  const back = () => {
    void signIn.reset();
    void signUp.reset();
    done();
  };

  const fail = useEffectEvent((message: string) => {
    noteSignInProblem(message);
    back();
  });

  const advance = useEffectEvent(async (kind: "signIn" | "signUp") => {
    const next = ssoNext(
      kind,
      { signIn, signUp, signInErrors, signUpErrors },
      UNSUPPORTED_SIGN_IN,
    );
    if (next.kind === "fail") return fail(next.message);
    if (next.send) {
      const answer =
        next.purpose === "verify"
          ? await signUp.verifications.sendEmailCode()
          : await signIn.mfa.sendEmailCode();
      if (answer.error) return fail(explain(answer.error));
    }
    setResume({ purpose: next.purpose, email: next.email });
  });

  useEffect(() => {
    if (!handoff || started.current) return;
    started.current = true;
    void advance(handoff);
  }, [handoff]);

  const reloaded =
    !resume &&
    ready &&
    !handoff &&
    !signIn.isTransferable &&
    !signUp.isTransferable &&
    !signIn.existingSession &&
    !signUp.existingSession &&
    signIn.status !== "complete" &&
    signIn.status !== "needs_first_factor" &&
    signIn.status !== "needs_second_factor" &&
    signUp.status === "missing_requirements" &&
    signUp.missingFields.length === 0 &&
    signUp.unverifiedFields.length === 1 &&
    signUp.unverifiedFields[0] === "email_address" &&
    signUp.verifications.emailAddress.strategy === "email_code" &&
    signUp.verifications.emailAddress.status === "unverified"
      ? { purpose: "verify" as const, email: signUp.emailAddress ?? "" }
      : undefined;

  const active = resume ?? reloaded;
  if (active) {
    return <SignIn ready={ready} resume={{ ...active, done, back }} />;
  }

  return (
    <Hero
      title={
        handoff
          ? "Sending a code…"
          : signIn.isTransferable
            ? "Creating your account…"
            : "Signing you in…"
      }
      mark={brandMark}
      scene="sign"
      tone="waiting"
    >
      <div className="do">
        <HandleSSOCallback
          navigateToApp={done}
          navigateToSignIn={() => setHandoff("signIn")}
          navigateToSignUp={() => setHandoff("signUp")}
        />
        <div>
          <Txt onClick={back}>Back to sign in</Txt>
        </div>
      </div>
    </Hero>
  );
}
