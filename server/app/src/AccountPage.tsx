import type { TeamAccess } from "@sikemux/protocol";
import { formatDay } from "./shared/lib/format";
import { IconMail } from "@shared/ui/Icons";
import {
  lazy,
  Suspense,
  useState,
  type MouseEvent,
  type ReactNode,
} from "react";

import "./account.css";
import { useAppAuth, useAppUser, useAuthConfig } from "./auth/context.tsx";
import { oidcProviderMark } from "./auth/oidc.tsx";
import { usePersonMark } from "./Avatar.tsx";
import { AppleMark, GitHubMark, GoogleMark, MicrosoftMark } from "./icons.tsx";
import { DELETE_ACCOUNT } from "./navigation.ts";
import {
  reporting,
  shareCrashReports,
  useCrashReportsShared,
} from "./reporting.ts";
import {
  Btn,
  btnClass,
  Ending,
  Page,
  Row,
  Rows,
  Section,
  Switch,
  Tile,
} from "./ui.tsx";
import { WorkAddressesCard } from "./WorkAddresses.tsx";

const SignInWaysCard = lazy(() =>
  import("./SignInWays.tsx").then(({ SignInWaysCard }) => ({
    default: SignInWaysCard,
  })),
);

const PROVIDER_MARKS: Record<string, { name: string; mark: ReactNode }> = {
  google: { name: "Google", mark: <GoogleMark /> },
  apple: { name: "Apple", mark: <AppleMark /> },
  github: { name: "GitHub", mark: <GitHubMark /> },
  microsoft: { name: "Microsoft", mark: <MicrosoftMark /> },
};

/** The ways the signed-in account can sign in, as the person knows them. */
export function useSignInWays() {
  const authConfig = useAuthConfig();
  const { user } = useAppUser();
  if (authConfig.provider === "oidc") {
    return [
      {
        name: authConfig.oidc.label,
        mark: oidcProviderMark(authConfig.oidc.providerKind),
      },
    ];
  }
  const providers = (user?.externalProviders ?? []).flatMap((name) => {
    const provider = PROVIDER_MARKS[name];
    return provider ? [provider] : [];
  });
  return providers.length > 0
    ? providers
    : [{ name: "Email code", mark: <IconMail size={16} /> }];
}

export function AccountPage({
  team,
  onDelete,
}: {
  team: TeamAccess;
  onDelete: (event: MouseEvent<HTMLAnchorElement>) => void;
}) {
  const authConfig = useAuthConfig();
  const { user } = useAppUser();
  const mark = usePersonMark();
  if (!user) return null;

  const isOidc = authConfig.provider === "oidc";
  const singleWay = !isOidc && user.externalProviders.length <= 1;

  return (
    <Page
      title="Account"
      lede={
        isOidc
          ? `Managed through ${authConfig.oidc.label}.`
          : singleWay
            ? "One way to sign in. Add another so you never get locked out."
            : "How you sign in."
      }
      mark={mark}
      scene="you"
    >
      <div className="acc-stack">
        {isOidc ? (
          <Section label="You sign in with">
            <Rows>
              <Row
                lead={
                  <Tile>
                    <span className="br">
                      {oidcProviderMark(authConfig.oidc.providerKind)}
                    </span>
                  </Tile>
                }
                name={authConfig.oidc.label}
                detail="Managed by your identity provider"
              />
            </Rows>
          </Section>
        ) : (
          <Suspense fallback={null}>
            <SignInWaysCard />
          </Suspense>
        )}
        {!isOidc ? <WorkAddressesCard team={team} /> : null}
        <ThisBrowser />
        <div className="acc-end">
          <Ending
            title="Delete your account"
            actions={
              <a
                className={btnClass({ bad: true })}
                href={DELETE_ACCOUNT}
                onClick={onDelete}
              >
                Delete account
              </a>
            }
          >
            Every device is signed out. Your hosts keep their files.
          </Ending>
        </div>
      </div>
    </Page>
  );
}

function ThisBrowser() {
  const { signOut, sessionCreatedAt } = useAppAuth();
  const sharing = useCrashReportsShared();
  const [leaving, setLeaving] = useState(false);
  const leave = () => {
    setLeaving(true);
    signOut({ redirectUrl: "/" }).catch(() => setLeaving(false));
  };
  return (
    <Section label="This browser">
      <Rows>
        {reporting ? (
          <Row
            name="Send crash reports"
            detail="Errors and page speed, without what you typed."
            end={
              <Switch
                label="Send crash reports"
                on={sharing}
                onChange={shareCrashReports}
              />
            }
          />
        ) : null}
        <Row
          name="Sign out"
          detail={
            sessionCreatedAt
              ? `Signed in since ${formatDay(sessionCreatedAt.toISOString(), "short")}. Of this browser only.`
              : "Of this browser only."
          }
          end={
            <Btn small quiet onClick={leave} disabled={leaving} busy={leaving}>
              {leaving ? "Signing out" : "Sign out"}
            </Btn>
          }
        />
      </Rows>
    </Section>
  );
}
