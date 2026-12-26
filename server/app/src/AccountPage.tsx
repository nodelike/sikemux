import { IconMail } from "@shared/ui/Icons";
import type { TeamAccess } from "@sikemux/protocol";
import {
  lazy,
  Suspense,
  useState,
  type MouseEvent,
  type ReactNode,
} from "react";

import { useAppearance, type Appearance } from "./appearance.ts";
import { useAppAuth, useAppUser, useAuthConfig } from "./auth/context.tsx";
import { oidcProviderMark } from "./auth/oidc.tsx";
import { AppleMark, GitHubMark, GoogleMark, MicrosoftMark } from "./icons.tsx";
import {
  Btn,
  btnClass,
  moveRadio,
  Page,
  Row,
  Rows,
  Section,
  SkeletonRows,
  Switch,
  Tile,
} from "./kit/index.ts";
import { DELETE_ACCOUNT } from "./navigation.ts";
import {
  reporting,
  shareCrashReports,
  useCrashReportsShared,
} from "./reporting.ts";
import { formatDay } from "./shared/lib/format";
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
  if (!user) return null;
  const oidc = authConfig.provider === "oidc" ? authConfig.oidc : undefined;

  return (
    <Page narrow title="Account" sub="How you sign in, and how Sikemux looks.">
      {oidc ? (
        <Section label="Sign-in">
          <Rows>
            <Row
              lead={<Tile>{oidcProviderMark(oidc.providerKind)}</Tile>}
              name={oidc.label}
              detail="Managed by your organization’s sign-in."
            />
          </Rows>
        </Section>
      ) : (
        <>
          <Suspense
            fallback={
              <Section label="Sign-in">
                <SkeletonRows rows={3} lead="squircle" />
              </Section>
            }
          >
            <SignInWaysCard />
          </Suspense>
          <WorkAddressesCard team={team} />
        </>
      )}
      <Looks />
      {reporting ? <Privacy /> : null}
      <SignOutAndAccount onDelete={onDelete} />
    </Page>
  );
}

const LOOKS: { value: Appearance; name: string; halves: string[] }[] = [
  { value: "dark", name: "Dark", halves: ["dark"] },
  { value: "light", name: "Light", halves: ["light"] },
  { value: "system", name: "System", halves: ["dark", "light"] },
];

function Looks() {
  const [appearance, choose] = useAppearance();
  return (
    <Section label="Appearance" foot="Saved in this browser.">
      <div
        className="card looks"
        role="radiogroup"
        aria-label="Appearance"
        onKeyDown={moveRadio}
      >
        {LOOKS.map(({ value, name, halves }) => (
          <button
            key={value}
            type="button"
            className="look"
            role="radio"
            aria-checked={appearance === value}
            tabIndex={appearance === value ? 0 : -1}
            onClick={() => choose(value)}
          >
            <span className="pic" aria-hidden="true">
              {halves.map((half) => (
                <span key={half} className={half}>
                  <i />
                  <em />
                </span>
              ))}
            </span>
            {name}
          </button>
        ))}
      </div>
    </Section>
  );
}

function Privacy() {
  const sharing = useCrashReportsShared();
  return (
    <Section label="Privacy">
      <Rows>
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
      </Rows>
    </Section>
  );
}

function SignOutAndAccount({
  onDelete,
}: {
  onDelete: (event: MouseEvent<HTMLAnchorElement>) => void;
}) {
  const { signOut, sessionCreatedAt } = useAppAuth();
  const [leaving, setLeaving] = useState(false);
  const leave = () => {
    setLeaving(true);
    signOut({ redirectUrl: "/" }).catch(() => setLeaving(false));
  };
  return (
    <Section label="Account actions">
      <Rows>
        <Row
          name="Sign out"
          detail={
            sessionCreatedAt
              ? `In this browser only. Signed in since ${formatDay(sessionCreatedAt.toISOString(), "short")}.`
              : "In this browser only."
          }
          end={
            <Btn onClick={leave} busy={leaving}>
              Sign out
            </Btn>
          }
        />
        <Row
          name="Delete account"
          detail="Every device is signed out. Your hosts keep their files."
          end={
            <a
              className={btnClass({ bad: true })}
              href={DELETE_ACCOUNT}
              onClick={onDelete}
            >
              Delete account
            </a>
          }
        />
      </Rows>
    </Section>
  );
}
