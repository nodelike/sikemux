import { HandleSSOCallback, useSignIn, useSignUp } from "@clerk/react";
import { explain, ssoNext } from "../shared/account/account";
import { useEffect, useEffectEvent, useRef, useState } from "react";

import { brandMark } from "../marks.ts";
import { noteSignInProblem } from "../navigation.ts";
import { Hero, Txt } from "../ui.tsx";
import ClerkSignIn, { UNSUPPORTED_SIGN_IN } from "./clerkSignIn.tsx";

/** A new account may first ask the person to prove they're human, in the widget Clerk draws inside the callback. */
export default function ClerkSsoCallback({
  done,
  ready,
}: {
  done: () => void;
  ready: boolean;
}) {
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
    return <ClerkSignIn ready={ready} resume={{ ...active, done, back }} />;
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
