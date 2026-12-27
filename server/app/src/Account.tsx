import { useAppAuth } from "./auth/context.tsx";
import {
  IconCreditCard,
  IconLaptop,
  IconPlug,
  IconRefresh,
  IconTag,
  IconUser,
} from "@shared/ui/Icons";
import {
  Suspense,
  useEffect,
  useEffectEvent,
  useState,
  type MouseEvent,
} from "react";

import { AccountPage } from "./AccountPage.tsx";
import { useBillingShown } from "./billingShown.ts";
import { ConnectorsPage } from "./Connectors.tsx";
import { DeleteAccount } from "./DeleteAccount.tsx";
import { DevicesPage, useDevices } from "./Devices.tsx";
import { JoinPage } from "./Join.tsx";
import { useLive } from "./live.ts";
import {
  extraPages,
  extraTopRoutes,
  heard,
  personalNavItems,
  slots,
  useOrgAccess,
  type OrgPart,
} from "./extensions.tsx";
import {
  APPS,
  BILLING,
  CONNECTORS,
  DELETE_ACCOUNT,
  HOSTS,
  JOIN,
  ORG_PAGES,
  orgPath,
  orgRoute,
  PRICING,
  START,
  TEAM,
  type OrgPage,
} from "./navigation.ts";
import {
  keepLastOrg,
  lastOrg,
  seesPage,
  useAsks,
  useOffers,
  useOrgs,
} from "./orgs.ts";
import {
  AuditLogPage,
  BillingPage,
  loadPages,
  OrgBillingPage,
  PeoplePage,
  PolicyPage,
  PricingPage,
  SettingsPage,
  StartPage,
} from "./pages.ts";
import { RestoreAccount, useAccountState } from "./RestoreAccount.tsx";
import { ConsoleShell, type NavItem } from "./Shell.tsx";
import { useSignIns } from "./SignIns.tsx";
import { Btn, Card, EmptyState, Page, SkeletonRows } from "./kit/index.ts";

const TITLES: Record<string, string> = {
  "/": "Account",
  [CONNECTORS]: "Connectors",
  [HOSTS]: "Devices",
  [APPS]: "Phones & apps",
  [BILLING]: "Billing",
  [PRICING]: "Pricing",
  [START]: "Start or join an org",
  [JOIN]: "Join an org",
  [DELETE_ACCOUNT]: "Delete your account",
};

/** Everything a signed-in person reaches: their own pages, their orgs' and the ones that fill the window. */
export function Account({
  ready,
  path,
  follow,
  go,
  onDeleted,
}: {
  ready: boolean;
  path: string;
  follow: (to: string) => (event: MouseEvent<HTMLAnchorElement>) => void;
  go: (to: string, options?: { replace?: boolean }) => void;
  onDeleted: (deletesAt?: string) => void;
}) {
  const { isSignedIn, userId } = useAppAuth();
  const [planVersion, setPlanVersion] = useState(0);
  const { account, staff, team, restored } = useAccountState(
    ready,
    planVersion,
  );
  const active = account.state === "active";
  const devices = useDevices(ready && active);
  const signIns = useSignIns(ready && active);
  const billingShown = useBillingShown(userId, ready && active, planVersion);
  const teamShown = team !== "shut";
  const canStart = team === "sold" || team === "preview";
  const offers = useOffers(canStart);
  const route = orgRoute(path);
  const orgs = useOrgs(teamShown, `${route?.id ?? ""} ${planVersion}`);
  const list = teamShown ? (orgs.list ?? []) : [];
  const org = list.find((each) => each.id === route?.id);
  const access = useOrgAccess(org);
  const asks = useAsks(
    slots.policyRepos ? undefined : org,
    `${route?.page} ${planVersion}`,
  );
  const current =
    route && org
      ? {
          org,
          page:
            seesPage(org, route.page, billingShown !== false, access) ||
            access.sees(route.page) === "pending"
              ? route.page
              : "people",
        }
      : undefined;
  const named = path === TEAM || route !== null;
  const settled =
    account.state !== "loading" &&
    billingShown !== undefined &&
    (!teamShown || orgs.list !== undefined || orgs.problem !== undefined);

  /** A path that names no page here goes to the nearest one there is. */
  const settle = useEffectEvent(() => {
    const last = lastOrg(list);
    if (path === TEAM)
      go(last ? orgPath(last.id) : canStart ? START : "/", { replace: true });
    else if (route && !org && orgs.list) go("/", { replace: true });
    else if (current && route && current.page !== route.page)
      go(orgPath(current.org.id, current.page), { replace: true });
    else if (route?.moved) go(route.moved, { replace: true });
    else if (route && !teamShown) go("/", { replace: true });
  });
  useEffect(() => {
    if (settled && named && !(orgs.problem && !orgs.list)) settle();
  }, [settled, named, path, orgs.list, orgs.problem, current?.page]);

  const currentId = current?.org.id;
  useEffect(() => {
    if (currentId) keepLastOrg(currentId);
  }, [currentId]);

  const personal = { staff, team, billed: billingShown === true };
  const extraRoute = extraTopRoutes.find((extra) => extra.match(path));
  const extraAllowed = extraRoute
    ? (extraRoute.when?.(personal) ?? true)
    : false;
  const extraWaiting = Boolean(extraRoute) && !extraAllowed && !settled;
  const extraTitle =
    extraRoute && extraAllowed
      ? typeof extraRoute.title === "function"
        ? extraRoute.title(path)
        : extraRoute.title
      : undefined;
  const ExtraTop = extraRoute && extraAllowed ? extraRoute.Body : undefined;

  const shown: Record<string, boolean> = {
    [BILLING]: billingShown === true,
    [PRICING]: staff,
    [START]: canStart,
  };
  /** On its way to a page that isn't known to be open yet. */
  const waiting = shown[path] === false && !settled;
  const page =
    path in TITLES && (shown[path] !== false || waiting) ? path : "/";
  const title = current
    ? `${pageName(current.page)} · ${current.org.name}`
    : (extraTitle ?? TITLES[page] ?? "Account");
  useEffect(() => {
    document.title = `${title} · Sikemux`;
  }, [title]);

  useEffect(loadPages, []);

  useLive(ready && isSignedIn === true && active, {
    onEvents: (events) => {
      heard(events);
      devices.apply(events);
      signIns.apply(events);
      if (
        events.some(
          (event) =>
            event.type === "plan.changed" || event.type === "orgs.changed",
        )
      )
        setPlanVersion((version) => version + 1);
    },
    onResync: () => {
      heard();
      devices.reload();
      signIns.reload();
      setPlanVersion((version) => version + 1);
    },
    onAccountDeleted: () => onDeleted(),
  });

  if (account.state === "deleting")
    return (
      <RestoreAccount deletesAt={account.deletesAt} onRestored={restored} />
    );
  if (page === DELETE_ACCOUNT)
    return (
      <DeleteAccount
        orgs={list}
        follow={follow}
        restorableDays={
          account.state === "active" ? account.restorableDays : undefined
        }
        load={devices.load}
        onBack={() => go("/")}
        onDeleted={onDeleted}
      />
    );
  const joined = async (id: string) => {
    await Promise.all([orgs.reload(), offers.reload()]);
    go(orgPath(id));
  };
  if (page === JOIN)
    return (
      <JoinPage
        canPaste={settled ? canStart : undefined}
        follow={follow}
        onHome={() => go("/", { replace: true })}
        onJoined={joined}
      />
    );

  const hosts =
    devices.load.state === "loaded"
      ? devices.load.devices.filter((device) => device.role === "host").length
      : 0;
  const you: NavItem[] = [
    { path: "/", name: "Account", icon: <IconUser size={15} /> },
    {
      path: HOSTS,
      name: "Devices",
      icon: <IconLaptop size={15} />,
      count: hosts,
    },
    { path: CONNECTORS, name: "Connectors", icon: <IconPlug size={15} /> },
  ];
  if (billingShown)
    you.push({
      path: BILLING,
      name: "Billing",
      icon: <IconCreditCard size={15} />,
    });
  if (staff)
    you.push({
      path: PRICING,
      name: "Pricing",
      icon: <IconTag size={15} />,
    });
  you.push(...personalNavItems(personal));

  const part = current && {
    org: current.org,
    team,
    under: route?.under ?? [],
    access,
    follow,
    go,
  };
  const onLeft = async () => {
    await orgs.reload();
    go("/", { replace: true });
  };

  const body =
    part && access.sees(current.page) === "pending" ? (
      <Opening page={current.page} />
    ) : part ? (
      <OrgPageBody
        key={part.org.id}
        page={current.page}
        part={part}
        version={planVersion}
        reload={orgs.reload}
        onSettled={asks.again}
        onLeft={onLeft}
      />
    ) : named ? (
      orgs.problem ? (
        <Page title="Orgs">
          <Card>
            <EmptyState
              title="Your orgs didn't load"
              actions={
                <Btn small onClick={() => void orgs.reload()}>
                  <IconRefresh size={14} />
                  Try again
                </Btn>
              }
            >
              {orgs.problem}
            </EmptyState>
          </Card>
        </Page>
      ) : (
        <Opening page={route?.page ?? "people"} />
      )
    ) : extraWaiting ? (
      <Opening page="/" />
    ) : ExtraTop ? (
      <ExtraTop
        path={path}
        ready={ready}
        staff={staff}
        team={team}
        follow={follow}
        go={go}
      />
    ) : waiting && page !== BILLING ? (
      <Opening page={page} />
    ) : page === START ? (
      <StartPage
        team={team}
        staff={staff}
        orgs={list}
        offers={offers.offers}
        follow={follow}
        onJoined={joined}
      />
    ) : page === PRICING ? (
      <PricingPage orgs={list} reload={orgs.reload} />
    ) : page === BILLING ? (
      <BillingPage
        version={planVersion}
        staff={staff}
        team={team}
        orgs={list}
        follow={follow}
      />
    ) : page === HOSTS || page === APPS ? (
      <DevicesPage
        key={page}
        tab={page === APPS ? "apps" : "hosts"}
        load={devices.load}
        remove={devices.remove}
        staff={staff}
        follow={follow}
      />
    ) : page === CONNECTORS ? (
      <ConnectorsPage signIns={signIns.load} />
    ) : (
      <AccountPage team={team} onDelete={follow(DELETE_ACCOUNT)} />
    );

  return (
    <ConsoleShell
      path={
        current
          ? orgPath(current.org.id, current.page)
          : named || extraWaiting
            ? ""
            : extraRoute && extraAllowed
              ? (extraRoute.navPath?.(path) ?? path)
              : page === APPS
                ? HOSTS
                : page
      }
      follow={follow}
      go={go}
      you={you}
      orgs={list}
      current={current?.org}
      team={team}
      billed={billingShown === true}
      access={access}
      asks={asks.count}
      canStart={canStart}
      offered={offers.offers.length > 0}
    >
      <Suspense
        fallback={
          <Opening
            page={current?.page ?? (extraAllowed ? path : page)}
            title={extraTitle}
          />
        }
      >
        {body}
      </Suspense>
    </ConsoleShell>
  );
}

function pageName(page: string): string {
  return (
    extraPages.find((extra) => extra.page === page)?.name ??
    ORG_PAGES[page as OrgPage]
  );
}

/** A page whose code or org is still on its way. */
function Opening({ page, title }: { page: string; title?: string }) {
  return (
    <Page
      title={title ?? TITLES[page] ?? pageName(page)}
      narrow={["/", BILLING, START, "policy", "billing", "settings"].includes(
        page,
      )}
    >
      <SkeletonRows rows={4} />
    </Page>
  );
}

function OrgPageBody({
  page,
  part,
  version,
  reload,
  onSettled,
  onLeft,
}: {
  page: string;
  part: OrgPart;
  version: number;
  reload: () => Promise<void>;
  onSettled: () => void;
  onLeft: () => Promise<void>;
}) {
  const Extra = extraPages.find((extra) => extra.page === page)?.Body;
  if (Extra) return <Extra {...part} />;
  switch (page) {
    case "policy":
      return <PolicyPage {...part} onSettled={onSettled} />;
    case "billing":
      return <OrgBillingPage {...part} version={version} />;
    case "audit-log":
      return <AuditLogPage org={part.org} />;
    case "settings":
      return <SettingsPage {...part} reload={reload} onLeft={onLeft} />;
    default:
      return (
        <PeoplePage
          {...part}
          version={version}
          reload={reload}
          onLeft={onLeft}
        />
      );
  }
}
