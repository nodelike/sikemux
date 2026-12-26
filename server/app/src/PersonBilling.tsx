import type {
  BillingCatalog,
  Org,
  Subscription,
  TeamAccess,
} from "@sikemux/protocol";
import { useState } from "react";

import { OrgAvatar } from "./Avatar.tsx";
import {
  BillNotLoaded,
  canPay,
  FeatureList,
  FREE_DURING_PREVIEW,
  Invoices,
  isRefundable,
  openSubs,
  PaymentMethod,
  RefundConfirm,
  seatsWord,
  TestMode,
  useBill,
  type LoadedBill,
} from "./BillingShared.tsx";
import {
  Btn,
  btnClass,
  Page,
  Row,
  Rows,
  Section,
  StatusPill,
  useToast,
  type Follow,
} from "./kit/index.ts";
import {
  featuresAdded,
  inPreview,
  money,
  priceText,
  productOf,
} from "./money.ts";
import { orgPath, START } from "./navigation.ts";
import { frozen } from "./orgs.ts";
import { formatDay } from "./shared/lib/format";
import { ShedBoxes } from "./Shed.tsx";

const SUB = "What you have, and what you pay for.";

/** The person's own plan and bill. */
export function BillingPage({
  version,
  staff,
  team,
  orgs,
  follow,
}: {
  version: number;
  staff: boolean;
  team: TeamAccess;
  orgs: Org[];
  follow: Follow;
}) {
  const { load, reload } = useBill(version);
  if (load.state !== "loaded")
    return (
      <BillNotLoaded
        load={load}
        reload={reload}
        sub={SUB}
        failBody="Your hosts and agents keep working."
      />
    );
  return (
    <PersonBill
      loaded={load}
      staff={staff}
      team={team}
      orgs={orgs}
      follow={follow}
      reload={reload}
    />
  );
}

function PersonBill({
  loaded,
  staff,
  team,
  orgs,
  follow,
  reload,
}: {
  loaded: LoadedBill;
  staff: boolean;
  team: TeamAccess;
  orgs: Org[];
  follow: Follow;
  reload: () => void;
}) {
  const { catalog, overview, invoices, readAt } = loaded;
  const { allowance, live, canBuy } = overview;
  const say = useToast();
  const [refundSub, setRefundSub] = useState<Subscription>();

  const open = openSubs(overview);
  const shedSubs = open.filter(
    (sub) => productOf(catalog, sub.product)?.kind === "shed",
  );
  const pays = canPay(overview);
  const planName =
    catalog.plans.find((plan) => plan.id === allowance.plan)?.name ??
    allowance.plan;
  const seatIn = orgs
    .filter((each) => allowance.seatOrgs?.includes(each.id))
    .map((each) => each.name);
  const seatOrgs = allowance.seatOrgs?.length ?? 0;

  const ownedOrgs =
    team === "sold" ? orgs.filter((org) => org.role === "owner") : [];
  const buys =
    pays &&
    (shedSubs.length > 0 || invoices.length > 0 || Boolean(overview.card));
  const shedRefunds = shedSubs.filter(
    (sub) => sub.refundRequestedAt || isRefundable(sub, readAt),
  );
  const freeFeatures =
    catalog.plans.find((plan) => plan.id === "free")?.features ?? [];

  return (
    <Page
      title={
        <>
          Billing <TestMode live={live} />
        </>
      }
      sub={SUB}
    >
      <Section label="Your plan">
        <Rows>
          <Row
            name={
              seatIn.length > 0
                ? `${planName}, through ${new Intl.ListFormat("en").format(seatIn)}`
                : planName
            }
            detail={
              seatIn.length > 0
                ? `Your ${seatIn.length > 1 ? "seats give" : "seat gives"} you Team features in ${seatIn.length > 1 ? "those orgs" : "that org"}. Everything solo is free on your own hosts.`
                : "Every agent, on every host, for nothing."
            }
            end={<StatusPill tone="ok">Active</StatusPill>}
          />
        </Rows>
      </Section>

      {ownedOrgs.length > 0 ? (
        <Section
          label={ownedOrgs.length === 1 ? "Org you own" : "Orgs you own"}
        >
          <Rows>
            {ownedOrgs.map((org) => {
              const to = orgPath(org.id, "billing");
              return (
                <Row
                  key={org.id}
                  lead={<OrgAvatar org={org} size={28} />}
                  name={org.name}
                  detail={
                    org.preview
                      ? "Team preview"
                      : frozen(org)
                        ? "Team ended"
                        : `Team, ${seatsWord(org.seats.limit)}`
                  }
                  end={
                    <a
                      className={btnClass({ small: true })}
                      href={to}
                      onClick={follow(to)}
                    >
                      Manage
                    </a>
                  }
                />
              );
            })}
          </Rows>
        </Section>
      ) : null}

      {seatOrgs === 0 ? (
        <TeamOffer catalog={catalog} team={team} orgs={orgs} follow={follow} />
      ) : null}

      <ShedBoxes
        catalog={catalog}
        bought={shedSubs}
        buying={staff}
        canBuy={canBuy}
        pays={pays}
        reload={reload}
        show={say}
      />

      {shedRefunds.length > 0 ? (
        <Section label="Shed refunds">
          <Rows>
            {shedRefunds.map((sub) => {
              const name = productOf(catalog, sub.product)?.name ?? sub.product;
              const bought = formatDay(sub.startedAt, "long");
              const amount = sub.refundAmount
                ? money(sub.refundAmount)
                : undefined;
              if (sub.refundRequestedAt)
                return (
                  <Row
                    key={sub.id}
                    name={`${name}, bought ${bought}`}
                    detail={`Refund${amount ? ` of ${amount}` : ""} asked on ${formatDay(sub.refundRequestedAt, "long")}. It takes a few days to come back, and ${name} ends then.`}
                  />
                );
              return (
                <Row
                  key={sub.id}
                  name={`${name}, bought ${bought}`}
                  detail={`${amount ?? "Everything paid on it so far"} comes back${sub.refundableUntil ? ` if you ask by ${formatDay(sub.refundableUntil, "long")}` : ""}. It's given once.`}
                  end={
                    <Btn small onClick={() => setRefundSub(sub)}>
                      Ask for a refund
                    </Btn>
                  }
                />
              );
            })}
          </Rows>
        </Section>
      ) : null}

      {buys ? (
        <>
          <PaymentMethod card={overview.card} query={{}} />
          <Invoices invoices={invoices} catalog={catalog} />
        </>
      ) : null}

      {freeFeatures.length > 0 ? (
        <Section label="In every account">
          <FeatureList features={freeFeatures} />
        </Section>
      ) : null}

      {refundSub ? (
        <RefundConfirm
          sub={refundSub}
          catalog={catalog}
          onClose={() => setRefundSub(undefined)}
          reload={reload}
          show={say}
        />
      ) : null}
    </Page>
  );
}

function TeamOffer({
  catalog,
  team,
  orgs,
  follow,
}: {
  catalog: BillingCatalog;
  team: TeamAccess;
  orgs: Org[];
  follow: Follow;
}) {
  const product = productOf(catalog, "team");
  if (
    !product ||
    (team !== "sold" && team !== "preview") ||
    orgs.some((org) => org.role === "owner")
  )
    return null;
  const preview = team === "preview";
  return (
    <Section
      label="Team"
      aside={
        <span className="fine">
          {preview ? FREE_DURING_PREVIEW : priceText(product, "month")}
        </span>
      }
      foot={
        <a
          className={btnClass({ primary: true, small: true })}
          href={START}
          onClick={follow(START)}
        >
          Start an org
        </a>
      }
    >
      <FeatureList
        features={featuresAdded(catalog, "team").added.filter(
          (feature) => !preview || inPreview(feature),
        )}
      />
    </Section>
  );
}
