import { lazy, StrictMode, Suspense, type ReactNode } from "react";
import { createRoot } from "react-dom/client";

import { fetchAuthConfig, type AuthConfig } from "./auth/context.tsx";
import { OidcAuthProvider } from "./auth/oidc.tsx";
import { config } from "./config.ts";
import { isPagePath, isRequestPath, isSharePath } from "./navigation.ts";
import { ReportedAccount, reporting, rootOptions } from "./reporting.ts";

/* A shared chat, artifact or request draws with the Mac's styles and the account pages with their own, so each loads only its own. */
const Page = isSharePath(location.pathname)
  ? lazy(() => import("./share/SharePage.tsx"))
  : isPagePath(location.pathname)
    ? lazy(() => import("./share/SharedPage.tsx"))
    : isRequestPath(location.pathname)
      ? lazy(() => import("./share/RequestPage.tsx"))
      : lazy(() => import("./App.tsx").then(({ App }) => ({ default: App })));

const ClerkAuthProvider = lazy(() => import("./auth/clerk.tsx"));

function Boot({
  authConfig,
  children,
}: {
  authConfig: AuthConfig;
  children: ReactNode;
}) {
  if (authConfig.provider === "oidc") {
    return (
      <OidcAuthProvider authConfig={authConfig}>{children}</OidcAuthProvider>
    );
  }
  return (
    <Suspense fallback={null}>
      <ClerkAuthProvider authConfig={authConfig}>{children}</ClerkAuthProvider>
    </Suspense>
  );
}

const rootEl = document.getElementById("root");
if (!rootEl) throw new Error("index.html has no #root");
const root = createRoot(rootEl, rootOptions);

void fetchAuthConfig(config.apiUrl).then((authConfig) => {
  root.render(
    <StrictMode>
      <Boot authConfig={authConfig}>
        {reporting && <ReportedAccount />}
        <Suspense fallback={null}>
          <Page />
        </Suspense>
      </Boot>
    </StrictMode>,
  );
});
