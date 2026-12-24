import {
  ClerkProvider,
  useAuth,
  useClerk,
  useSession,
  useUser,
} from "@clerk/react";
import { chooseFactor } from "../shared/account/account";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import "../account.css";
import { problemText } from "../api.ts";
import { config } from "../config.ts";
import { Btn, Dialog, Problem } from "../ui.tsx";
import { CodeEntry, PasswordField } from "./authFields.tsx";
import {
  AppAuthContext,
  AuthConfigContext,
  type AppAuthValue,
  type AppUser,
  type AuthConfig,
  type GetTokenOptions,
  type ReverificationLevel,
} from "./context.tsx";

type ClerkConfig = Extract<AuthConfig, { provider: "clerk" }>;

type Ask = {
  level: ReverificationLevel | undefined;
  complete: () => void;
  cancel: () => void;
};

type Step =
  | { kind: "starting" }
  | { kind: "email"; email: string }
  | { kind: "password" }
  | { kind: "authenticator" }
  | { kind: "unsupported" };

function secondStep(factors: { strategy: string }[] | null): Step {
  return factors?.some((factor) => factor.strategy === "totp")
    ? { kind: "authenticator" }
    : { kind: "unsupported" };
}

function ClerkReverifyDialog({ ask }: { ask: Ask }) {
  const { session } = useSession();
  const { signOut } = useClerk();
  const [step, setStep] = useState<Step>({ kind: "starting" });
  const [code, setCode] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string>();
  const started = useRef<Ask>(undefined);

  useEffect(() => {
    if (!session || started.current === ask) return;
    started.current = ask;
    void (async () => {
      try {
        const verification = await session.startVerification({
          level: ask.level ?? "first_factor",
        });
        if (verification.status === "complete") return ask.complete();
        if (verification.status === "needs_second_factor")
          return setStep(secondStep(verification.supportedSecondFactors));
        const factor = chooseFactor(verification.supportedFirstFactors ?? []);
        if (factor?.strategy === "email_code") {
          await session.prepareFirstFactorVerification({
            strategy: "email_code",
            emailAddressId: factor.emailAddressId,
          });
          setStep({ kind: "email", email: factor.to });
        } else {
          setStep(factor ? { kind: "password" } : { kind: "unsupported" });
        }
      } catch (error) {
        setProblem(problemText(error));
      }
    })();
  }, [session, ask]);

  const attempt = async (
    verify: () => ReturnType<NonNullable<typeof session>["startVerification"]>,
  ) => {
    setBusy(true);
    setProblem(undefined);
    try {
      const verification = await verify();
      if (verification.status === "complete") return ask.complete();
      setCode("");
      setStep(secondStep(verification.supportedSecondFactors));
    } catch (error) {
      setCode("");
      setProblem(problemText(error));
    } finally {
      setBusy(false);
    }
  };

  const typeCode = (typed: string) => {
    setCode(typed);
    if (typed.length !== 6 || !session) return;
    void attempt(() =>
      step.kind === "authenticator"
        ? session.attemptSecondFactorVerification({
            strategy: "totp",
            code: typed,
          })
        : session.attemptFirstFactorVerification({
            strategy: "email_code",
            code: typed,
          }),
    );
  };

  const submitPassword = () => {
    if (!session || !password) return;
    void attempt(() =>
      session.attemptFirstFactorVerification({
        strategy: "password",
        password,
      }),
    );
  };

  const digits = (
    <CodeEntry
      code={code}
      onChange={typeCode}
      disabled={busy}
      failed={problem !== undefined && code.length === 0}
    />
  );

  return (
    <Dialog
      title="Confirm it's you"
      busy={busy}
      onClose={ask.cancel}
      onSubmit={step.kind === "password" ? submitPassword : undefined}
      foot={
        <>
          <Btn quiet onClick={ask.cancel} disabled={busy}>
            Cancel
          </Btn>
          {step.kind === "password" ? (
            <Btn type="submit" disabled={!password} busy={busy}>
              Confirm
            </Btn>
          ) : step.kind === "unsupported" ? (
            <Btn
              disabled={busy}
              onClick={() => void signOut({ redirectUrl: "/" })}
            >
              Sign out
            </Btn>
          ) : null}
        </>
      }
    >
      {step.kind === "starting" && !problem ? (
        <p className="rv-busy">
          <span className="rv-spin" aria-hidden="true" />
          One moment…
        </p>
      ) : null}
      {step.kind === "email" ? (
        <>
          <p>
            This needs a recent sign-in. Sikemux sent a code to{" "}
            <span className="lit">{step.email}</span>.
          </p>
          {digits}
        </>
      ) : null}
      {step.kind === "authenticator" ? (
        <>
          <p>Enter the code from your authenticator app.</p>
          {digits}
        </>
      ) : null}
      {step.kind === "password" ? (
        <>
          <p>This needs a recent sign-in. Enter your password.</p>
          <PasswordField
            value={password}
            onChange={setPassword}
            autoComplete="current-password"
          />
        </>
      ) : null}
      {step.kind === "unsupported" ? (
        <p>
          Your account can&rsquo;t confirm here. Sign out and sign in again,
          then try once more.
        </p>
      ) : null}
      <Problem>{problem}</Problem>
    </Dialog>
  );
}

function ClerkAuthBridge({ children }: { children: ReactNode }) {
  const { isLoaded, isSignedIn, userId, getToken } = useAuth();
  const { user: clerkUser } = useUser();
  const { signOut } = useClerk();
  const { session } = useSession();
  const [ask, setAsk] = useState<Ask>();

  const user = useMemo<AppUser | null>(() => {
    if (!clerkUser) return null;
    return {
      id: clerkUser.id,
      fullName: clerkUser.fullName,
      firstName: clerkUser.firstName,
      username: clerkUser.username,
      primaryEmailAddress: clerkUser.primaryEmailAddress
        ? { emailAddress: clerkUser.primaryEmailAddress.emailAddress }
        : null,
      imageUrl: clerkUser.hasImage ? clerkUser.imageUrl : null,
      hasImage: clerkUser.hasImage,
      externalProviders: clerkUser.externalAccounts.map(
        (account) => account.provider,
      ),
      reload: async () => {
        await clerkUser.reload();
      },
    };
  }, [clerkUser]);

  const stableGetToken = useCallback(
    (options?: GetTokenOptions) =>
      getToken(options?.skipCache ? { skipCache: true } : undefined),
    [getToken],
  );

  const stableSignOut = useCallback(
    (options?: { redirectUrl?: string }) => signOut(options),
    [signOut],
  );

  const requestReverification = useCallback(
    (level?: ReverificationLevel) =>
      new Promise<void>((resolve, reject) => {
        setAsk({
          level,
          complete: () => {
            setAsk(undefined);
            resolve();
          },
          cancel: () => {
            setAsk(undefined);
            const error = new Error("Reverification cancelled") as Error & {
              code: string;
            };
            error.code = "reverification_cancelled";
            reject(error);
          },
        });
      }),
    [],
  );

  const value = useMemo<AppAuthValue>(
    () => ({
      provider: "clerk",
      isLoaded,
      isSignedIn: Boolean(isSignedIn),
      userId: userId ?? null,
      user,
      sessionCreatedAt: session?.createdAt ?? null,
      getToken: stableGetToken,
      signOut: stableSignOut,
      requestReverification,
    }),
    [
      isLoaded,
      isSignedIn,
      requestReverification,
      session?.createdAt,
      stableGetToken,
      stableSignOut,
      user,
      userId,
    ],
  );

  return (
    <AppAuthContext.Provider value={value}>
      {children}
      {ask ? <ClerkReverifyDialog ask={ask} /> : null}
    </AppAuthContext.Provider>
  );
}

/** Lazy-loaded Clerk auth provider; never imported when the server runs in Direct OIDC mode. */
export default function ClerkAuthProvider({
  authConfig,
  children,
}: {
  authConfig: ClerkConfig;
  children: ReactNode;
}) {
  const publishableKey =
    authConfig.clerk.publishableKey || config.clerkPublishableKey;
  return (
    <AuthConfigContext.Provider value={authConfig}>
      <ClerkProvider
        publishableKey={publishableKey}
        prefetchUI={false}
        afterSignOutUrl="/"
      >
        <ClerkAuthBridge>{children}</ClerkAuthBridge>
      </ClerkProvider>
    </AuthConfigContext.Provider>
  );
}
