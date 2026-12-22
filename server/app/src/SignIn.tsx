import { lazy, Suspense, type ReactNode } from "react";

import { useAuthConfig } from "./auth/context.tsx";
import { OidcSignIn } from "./auth/oidc.tsx";

export { CodeEntry, PasswordField } from "./auth/authFields.tsx";

const ClerkSignIn = lazy(() => import("./auth/clerkSignIn.tsx"));

export function SignIn({
  ready,
  intro,
  notice,
  resume,
}: {
  ready: boolean;
  intro?: { title: string; lede: ReactNode };
  notice?: ReactNode;
  resume?: {
    purpose: "verify" | "trust";
    email: string;
    done: () => void;
    back: () => void;
  };
}) {
  const authConfig = useAuthConfig();
  if (authConfig.provider === "oidc") {
    return <OidcSignIn ready={ready} intro={intro} notice={notice} />;
  }
  return (
    <Suspense fallback={null}>
      <ClerkSignIn
        ready={ready}
        intro={intro}
        notice={notice}
        resume={resume}
      />
    </Suspense>
  );
}
