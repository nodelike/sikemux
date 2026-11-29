import { formatDay } from "@shared/lib/format";
import type {
  BillingCatalog,
  Org,
  Subscription,
  TeamAccess,
} from "@sikemux/protocol";
import { useState, type MouseEvent } from "react";

import { OrgAvatar } from "./Avatar.tsx";
import {
  BillNotLoaded,
  canPay,
  CardLine,
  FeatureList,
  FREE_DURING_PREVIEW,
  InvoiceTable,
  isRefundable,
  openSubs,
  RefundConfirm,
  seatsWord,
  TestMode,
  useBill,
  useShow,
  type BillWear,
  type LoadedBill,
} from "./BillingShared.tsx";
import { iconMark } from "./marks.ts";
import {
  featuresAdded,
  inPreview,
  money,
  priceText,
  productOf,
} from "./money.ts";
import { orgPath, START } from "./navigation.ts";
import { frozen } from "./orgs.ts";
import { ShedBoxes } from "./Shed.tsx";
import { btnClass, Page, Row, Rows, Section, Txt } from "./ui.tsx";
import "./billing.css";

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
  follow: (to: string) => (event: MouseEvent<HTMLAnchorElement>) => void;
}) {
  const { load, reload } = useBill(version);
  const wear: BillWear = { mark: iconMark("card"), scene: "you" };
  if (load.state !== "loaded")
    return (
      <BillNotLoaded
        load={load}
        reload={reload}
        wear={wear}
        lede="Your own plan."
        failTitle="The plan didn't load"
        failBody="Your hosts and agents keep working."
      />
    );
  return (
    <PersonBill
      loaded={load}
      wear={wear}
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
  wear,
  staff,
  team,
  orgs,
  follow,
  reload,
}: {
  loaded: LoadedBill;
  wear: BillWear;
  staff: boolean;
  team: TeamAccess;
  orgs: Org[];
  follow: (to: string) => (event: MouseEvent<HTMLAnchorElement>) => void;
  reload: () => void;
}) {
  const { catalog, overview, invoices, readAt } = loaded;
  const { allowance, live, canBuy } = overview;
  const show = useShow();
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
  const seat = seatIn.length > 0;
  const seatOrgs = allowance.seatOrgs?.length ?? 0;

  const heroTitle = seat
    ? `${planName}, through ${new Intl.ListFormat("en").format(seatIn)}`
    : "Free";

  const heroDetail = seat
    ? `Your ${seatIn.length > 1 ? "seats give" : "seat gives"} you Team features in ${seatIn.length > 1 ? "those orgs" : "that org"}. Everything solo is free on your own hosts.`
    : "Every agent, on every host, for nothing.";

  const ownedOrgs =
    team === "sold" ? orgs.filter((org) => org.role === "owner") : [];
  const showMoneyColumn =
    pays &&
    (shedSubs.length > 0 || invoices.length > 0 || Boolean(overview.card));
  const shedRefunds = shedSubs.filter(
    (sub) => sub.refundRequestedAt || isRefundable(sub, readAt),
  );
  const freeFeatures =
    catalog.plans.find((plan) => plan.id === "free")?.features ?? [];

  return (
    <Page
      {...wear}
      title="Billing"
      tag={<TestMode live={live} />}
      lede="Your own plan."
    >
      <div className="bill-hero">
        <h2>{heroTitle}</h2>
        <p>{heroDetail}</p>
      </div>

      <div className="bill-cols">
        <Section label="What you have">
          <FeatureList features={freeFeatures} />
        </Section>
        <div className="bill-side">
          {showMoneyColumn ? (
            <>
              <Section label="Card">
                <CardLine card={overview.card} declined={false} query={{}} />
              </Section>
              <Section
                label="Invoices"
                count={invoices.length || undefined}
                foot={
                  invoices.length === 0
                    ? `What you pay for a plan in its first ${catalog.refundDays} days comes back in full if you ask within them, once for each plan.`
                    : undefined
                }
              >
                <InvoiceTable compact invoices={invoices} catalog={catalog} />
              </Section>
            </>
          ) : null}
          {ownedOrgs.length > 0 ? (
            <Section
              label={
                ownedOrgs.length === 1 ? "Org you pay for" : "Orgs you pay for"
              }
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
                          className={btnClass({ small: true, quiet: true })}
                          href={to}
                          onClick={follow(to)}
                        >
                          Open
                        </a>
                      }
                    />
                  );
                })}
              </Rows>
            </Section>
          ) : null}
        </div>
      </div>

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
        show={show}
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
                    <Txt onClick={() => setRefundSub(sub)}>
                      Ask for a refund
                    </Txt>
                  }
                />
              );
            })}
          </Rows>
        </Section>
      ) : null}

      {planSub && pays && !refunding && !planSub.cancelAtPeriodEnd ? (
        <Ending
          title={`Cancel ${planName}`}
          actions={
            <>
              {canRefundPlan ? (
                <Txt onClick={() => setRefundSub(planSub)}>
                  Ask for a refund
                </Txt>
              ) : null}
              <Btn bad onClick={() => setCancelling(true)}>
                Cancel {planName}
              </Btn>
            </>
          }
        >
          {planSub.seatPause
            ? `${planName} ends now, and the days you'd already paid are refunded.`
            : `You keep it until ${ends}.${canRefundPlan ? ` What you pay in its first ${catalog.refundDays} days can be refunded.` : ""}`}
        </Ending>
      ) : planSub && pays && !refunding && canRefundPlan ? (
        <Ending
          title="Something wrong with a charge?"
          actions={
            <Txt onClick={() => setRefundSub(planSub)}>Ask for a refund</Txt>
          }
        >
          What you pay for a plan in its first {catalog.refundDays} days comes
          back in full if you ask within them, once for each plan.
        </Ending>
      ) : null}

      {planSub && planAsk ? (
        <ChangePlanDialog
          sub={planSub}
          catalog={catalog}
          asked={planAsk}
          onAsk={setPlanAsk}
          onClose={() => setPlanAsk(undefined)}
          onChanged={(text) => {
            reload();
            show(text);
          }}
        />
      ) : null}

      {planSub && cancelling ? (
        <CancelPlanConfirm
          sub={planSub}
          name={planName}
          onClose={() => setCancelling(false)}
          reload={reload}
          show={show}
        />
      ) : null}

      {refundSub ? (
        <RefundConfirm
          sub={refundSub}
          catalog={catalog}
          onClose={() => setRefundSub(undefined)}
          reload={reload}
          show={show}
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
  follow: (to: string) => (event: MouseEvent<HTMLAnchorElement>) => void;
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
        <span className="soft">
          {preview ? FREE_DURING_PREVIEW : priceText(product, "month")}
        </span>
      }
      foot={
        <a
          className={btnClass({ small: true })}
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
