import {
  IconCircleAlert,
  IconClock,
  IconCreditCard,
  IconHourglass,
  IconPause,
} from "@shared/ui/Icons";
import type { ChangeWhen, Org, Subscription } from "@sikemux/protocol";
import { useState } from "react";

import { problemText } from "./api.ts";
import {
  BillNotLoaded,
  CancelPlanConfirm,
  canPay,
  cardName,
  chargedToday,
  heldChange,
  Invoices,
  isRefundable,
  mayChange,
  NOT_OPEN,
  PaymentMethod,
  planSubOf,
  PreviewQuote,
  previewReady,
  Quote,
  RefundConfirm,
  seatsWord,
  Stepper,
  TestMode,
  useBill,
  useChangePreview,
  useCheckout,
  usePortal,
  type LoadedBill,
  type Show,
} from "./BillingShared.tsx";
import { useClient } from "./client.ts";
import type { OrgPart } from "./extensions.tsx";
import {
  Btn,
  Labelled,
  Modal,
  Notice,
  Page,
  Problem,
  Row,
  Rows,
  Section,
  StatusPill,
  useAction,
  useToast,
} from "./kit/index.ts";
import { money, priceOf, productOf, times } from "./money.ts";
import { frozen, useLoad } from "./orgs.ts";
import { freeSeats } from "./Seats.tsx";
import { formatDay } from "./shared/lib/format";

/** The org's own plan and bill, for its owners. */
export function OrgBillingPage({
  org,
  version,
  team,
}: OrgPart & { version: number }) {
  const { load, reload } = useBill(version, org.id);
  if (load.state !== "loaded")
    return (
      <BillNotLoaded
        load={load}
        reload={reload}
        sub={subOf(org)}
        planRows={4}
        failBody="We couldn't reach Sikemux. Nothing was changed."
      />
    );
  return (
    <OrgBill
      loaded={load}
      org={org}
      version={version}
      team={team}
      reload={reload}
    />
  );
}

const subOf = (org: Org) => `The plan, seats and invoices for ${org.name}.`;

function OrgBill({
  loaded,
  org,
  version,
  team,
  reload,
}: {
  loaded: LoadedBill;
  org: Org;
  version: number;
  team: OrgPart["team"];
  reload: () => void;
}) {
  const { catalog, overview, invoices, readAt } = loaded;
  const { live, canBuy } = overview;
  const client = useClient();
  const say = useToast();
  const portal = usePortal({ org: org.id });
  const resumeAction = useAction();
  const keepAction = useAction();
  const [open, setOpen] = useState<"seats" | "cancel" | "refund">();

  const planSub = planSubOf(loaded);
  const pays = canPay(overview);
  const product = productOf(catalog, "team");
  const unit = priceOf(product, "month");
  const each = unit ? money(unit, { cents: false }) : undefined;
  const ends = planSub ? formatDay(planSub.currentPeriodEnd, "long") : "";
  const lapsed = planSub?.status === "lapsed";
  const refunding = Boolean(planSub?.refundRequestedAt);
  const ending = Boolean(planSub?.cancelAtPeriodEnd || refunding);
  const held = planSub ? heldChange(planSub) : undefined;
  const preview = org.preview && !planSub && !frozen(org);
  const ended = overview.subscriptions
    .filter((sub) => sub.status === "ended" && sub.product === "team")
    .sort((a, b) => b.currentPeriodEnd.localeCompare(a.currentPeriodEnd))[0];
  const failedInvoice = lapsed
    ? invoices.find((invoice) => invoice.status === "failed")
    : undefined;
  const cost = (seats: number) =>
    unit ? `${money(times(unit, seats), { cents: false })} a month` : "";
  const people = useLoad(async () => {
    const routes = await client("see who holds the seats");
    return (await routes.listOrgMembers(org.id)).members.length;
  }, `${org.id}:${version}`).data;
  const heldWords =
    people === undefined
      ? `${org.seats.held} used by members and open invites.`
      : `${[
          `${people} ${people === 1 ? "person" : "people"}`,
          org.seats.held > people && `${org.seats.held - people} invited`,
          `${freeSeats(org)} free`,
        ]
          .filter(Boolean)
          .join(", ")}.`;

  const notice = (() => {
    if (!planSub) {
      if (preview) return undefined;
      if (team !== "sold")
        return (
          <Notice icon={<IconPause size={16} />} title="Team is paused">
            It isn&apos;t open to your account now. People stay in {org.name}{" "}
            and keep their own hosts. Nothing is deleted.
          </Notice>
        );
      return ended ? (
        <Notice
          tone="warn"
          icon={<IconHourglass size={16} />}
          title={`Team ended on ${formatDay(ended.currentPeriodEnd, "long")}`}
        >
          {org.name} is frozen. Its people, groups and rules are kept, and come
          back the moment you renew.
        </Notice>
      ) : undefined;
    }
    if (lapsed)
      return (
        <Notice
          tone="bad"
          icon={<IconCircleAlert size={16} />}
          title={
            failedInvoice
              ? `The card was declined on ${formatDay(failedInvoice.at, "long")}`
              : "The card was declined"
          }
          actions={
            pays ? (
              <Btn small busy={portal.busy} onClick={() => void portal.open()}>
                Change card
              </Btn>
            ) : null
          }
        >
          Invites and org features are frozen until it&apos;s paid; everyone
          keeps their own hosts.
          {pays ? "" : " Only whoever pays for it can change the card."}
        </Notice>
      );
    if (refunding)
      return (
        <Notice icon={<IconClock size={16} />} title="A refund is on its way">
          {planSub.refundAmount
            ? `${money(planSub.refundAmount)} goes back`
            : "Your refund goes back"}
          {overview.card ? ` to ${cardName(overview.card)}` : ""}. Team ends
          once it settles.
        </Notice>
      );
    if (overview.payer === "departed")
      return (
        <Notice
          tone="bad"
          icon={<IconCircleAlert size={16} />}
          title="The person who paid left"
        >
          Whoever paid for it no longer owns the org, so it ends on {ends} and
          can be bought again then.
        </Notice>
      );
    if (overview.payer === "another_owner")
      return (
        <Notice
          icon={<IconCreditCard size={16} />}
          title="Another owner pays for Team"
        >
          Only they can change the card or cancel. You can still see the bill.
        </Notice>
      );
    if (planSub.cancelAtPeriodEnd)
      return (
        <Notice
          tone="warn"
          icon={<IconHourglass size={16} />}
          title={`Team ends on ${ends}`}
          actions={
            pays ? (
              <Btn
                small
                busy={resumeAction.busy}
                onClick={() =>
                  void resumeAction.run(
                    async () => {
                      await (
                        await client("keep your plan")
                      ).resumeSubscription(planSub.id);
                      reload();
                      say(`Team renews on ${ends}.`);
                    },
                    (error) =>
                      `${problemText(error)} It still ends on ${ends}.`,
                  )
                }
              >
                Keep Team
              </Btn>
            ) : null
          }
        >
          Everyone keeps it until then. Keep it and nothing changes.
        </Notice>
      );
    if (held)
      return (
        <Notice
          icon={<IconClock size={16} />}
          title={`${seatsWord(held.quantity)} from ${ends}`}
          actions={
            pays ? (
              <Btn
                small
                busy={keepAction.busy}
                onClick={() =>
                  void keepAction.run(
                    async () => {
                      await (
                        await client("keep your plan as it is")
                      ).changeSubscription(planSub.id, {
                        product: planSub.product,
                        interval: planSub.interval,
                        quantity: planSub.quantity,
                      });
                      reload();
                      say("Team renews as it is now.");
                    },
                    (error) =>
                      `${problemText(error)} The change still happens on ${ends}.`,
                  )
                }
              >
                Keep {seatsWord(planSub.quantity)}
              </Btn>
            ) : null
          }
        >
          All {seatsWord(planSub.quantity)} stay until then.
        </Notice>
      );
    return undefined;
  })();

  const changeSeats =
    planSub?.status === "active" && mayChange(planSub, pays, canBuy);

  return (
    <Page
      narrow
      title={
        <>
          Billing <TestMode live={live} />
        </>
      }
      sub={subOf(org)}
      notice={notice}
    >
      <Problem>
        {portal.problem ?? resumeAction.problem ?? keepAction.problem}
      </Problem>

      {preview ? (
        <Section label="Plan">
          <Rows>
            <Row
              name="Team"
              detail="Free while we finish it. Nothing is charged without your yes."
              end={<StatusPill>Preview</StatusPill>}
            />
            <Row
              name="Seats"
              detail={heldWords}
              end={`${org.seats.limit} included`}
            />
            <Row
              name="After the preview"
              detail="Owners get 30 days' notice, then choose whether to keep it. People, domains and the log carry over."
              end={each ? `${each} a seat each month` : undefined}
            />
          </Rows>
        </Section>
      ) : planSub ? (
        <>
          <Section label="Plan">
            <Rows>
              <Row
                name="Team"
                detail={each ? `${each} a seat each month.` : undefined}
                end={
                  <StatusPill
                    tone={
                      lapsed
                        ? "bad"
                        : ending || overview.payer === "departed"
                          ? "wait"
                          : "ok"
                    }
                  >
                    {lapsed
                      ? "Payment failed"
                      : refunding
                        ? "Refunding"
                        : ending
                          ? "Cancelling"
                          : "Active"}
                  </StatusPill>
                }
              />
              <Row
                name="Seats"
                detail={
                  held ? `${seatsWord(held.quantity)} from ${ends}.` : heldWords
                }
                end={
                  <>
                    <span>{seatsWord(planSub.quantity)}</span>
                    {changeSeats ? (
                      <Btn small onClick={() => setOpen("seats")}>
                        Change seats
                      </Btn>
                    ) : null}
                  </>
                }
              />
              <Row
                name={ending ? "Ends" : lapsed ? "Unpaid" : "Next bill"}
                detail={
                  lapsed && failedInvoice
                    ? `Declined on ${formatDay(failedInvoice.at, "long")}.`
                    : undefined
                }
                end={
                  refunding
                    ? "When the refund settles"
                    : ending
                      ? ends
                      : lapsed
                        ? failedInvoice
                          ? money(failedInvoice.total)
                          : "Past due"
                        : unit
                          ? `${money(times(unit, (planSub.atRenewal ?? planSub).quantity))} on ${ends}`
                          : ends
                }
              />
              <Row
                name="Paid by"
                detail="The owner who holds the payment method."
                end={
                  overview.payer === "another_owner"
                    ? "Another owner"
                    : overview.payer === "departed"
                      ? "Nobody"
                      : "You"
                }
              />
            </Rows>
          </Section>
          {pays ? (
            <PaymentMethod
              card={overview.card}
              declined={lapsed}
              query={{ org: org.id }}
            />
          ) : null}
        </>
      ) : team === "sold" ? (
        <BuyTeam
          org={org}
          ended={ended}
          unit={unit}
          max={product?.maxQuantity ?? 1000}
          canBuy={canBuy}
        />
      ) : null}

      {planSub || preview || invoices.length > 0 || team === "sold" ? (
        <Invoices
          invoices={invoices}
          catalog={catalog}
          empty={preview ? "None while it's free." : undefined}
        />
      ) : null}

      {planSub && pays && isRefundable(planSub, readAt) ? (
        <Section label="Refund">
          <Rows>
            <Row
              wrap
              name="Ask for a refund"
              detail={`What you pay for Team in its first ${catalog.refundDays} days comes back in full, once for each plan.${planSub.refundableUntil ? ` Open until ${formatDay(planSub.refundableUntil, "long")}.` : ""}`}
              end={
                <Btn onClick={() => setOpen("refund")}>Ask for a refund</Btn>
              }
            />
          </Rows>
        </Section>
      ) : null}

      {planSub && pays && !ending ? (
        <Section label="Cancel">
          <Rows>
            <Row
              wrap
              name="Cancel plan"
              detail={`Everyone keeps it until ${ends}, the end of the month you paid for.`}
              end={
                <Btn bad onClick={() => setOpen("cancel")}>
                  Cancel plan
                </Btn>
              }
            />
          </Rows>
        </Section>
      ) : null}

      {planSub && open === "seats" ? (
        <SeatsDialog
          org={org}
          sub={planSub}
          max={product?.maxQuantity ?? 1000}
          cost={cost}
          onClose={() => setOpen(undefined)}
          reload={reload}
          show={say}
        />
      ) : null}
      {planSub && open === "cancel" ? (
        <CancelPlanConfirm
          sub={planSub}
          name="Team"
          onClose={() => setOpen(undefined)}
          reload={reload}
          show={say}
        />
      ) : null}
      {planSub && open === "refund" ? (
        <RefundConfirm
          sub={planSub}
          catalog={catalog}
          onClose={() => setOpen(undefined)}
          reload={reload}
          show={say}
        />
      ) : null}
    </Page>
  );
}

/** No plan now: how many seats to start, or renew, Team with. */
function BuyTeam({
  org,
  ended,
  unit,
  max,
  canBuy,
}: {
  org: Org;
  ended?: Subscription;
  unit?: ReturnType<typeof priceOf>;
  max: number;
  canBuy: boolean;
}) {
  const checkout = useCheckout();
  const least = Math.max(1, org.seats.held);
  const [picked, setPicked] = useState(ended?.quantity ?? least);
  const seats = Math.max(least, picked);
  return (
    <Section
      label="Plan"
      foot="Payment opens on the payment provider's own page."
    >
      <Rows>
        <Row
          name="Team"
          detail={
            unit
              ? `${money(unit, { cents: false })} a seat each month. Shared rules, model keys, groups, domains and an audit log.`
              : "Shared rules, model keys, groups, domains and an audit log."
          }
          end={
            <StatusPill tone={ended ? "wait" : undefined}>
              {ended ? "Frozen" : "No plan"}
            </StatusPill>
          }
        />
        <Row
          wrap
          name="Seats"
          detail={`${org.seats.held} used by members and open invites.`}
          end={
            <Stepper
              label="Seats"
              value={seats}
              min={least}
              max={max}
              onChange={setPicked}
            />
          }
        />
        <Row
          name="Total"
          detail="Billed monthly."
          end={
            <>
              {unit ? (
                <b className="amount">
                  {money(times(unit, seats), { cents: false })} a month
                </b>
              ) : null}
              <Btn
                primary
                disabled={!canBuy}
                busy={checkout.busy}
                onClick={() =>
                  void checkout.go((routes) =>
                    routes.startCheckout({
                      product: "team",
                      interval: "month",
                      quantity: seats,
                      orgId: org.id,
                    }),
                  )
                }
              >
                {canBuy ? (ended ? "Renew Team" : "Start Team") : NOT_OPEN}
              </Btn>
            </>
          }
        />
      </Rows>
      <Problem>{checkout.problem}</Problem>
    </Section>
  );
}

function SeatsDialog({
  org,
  sub,
  max,
  cost,
  onClose,
  reload,
  show,
}: {
  org: Org;
  sub: Subscription;
  max: number;
  cost: (seats: number) => string;
  onClose: () => void;
  reload: () => void;
  show: Show;
}) {
  const client = useClient();
  const action = useAction();
  const least = Math.max(1, org.seats.held);
  const [seats, setSeats] = useState(Math.max(least, sub.quantity));
  const more = seats - sub.quantity;
  const when: ChangeWhen = more > 0 ? "now" : "renewal";
  const change = more === 0 ? undefined : { quantity: seats, when };
  const seen = useChangePreview(sub.id, change);
  const ends = formatDay(sub.currentPeriodEnd, "long");

  const save = () =>
    change &&
    void action.run(
      async () => {
        await (
          await client("change your seats")
        ).changeSubscription(sub.id, change);
        onClose();
        reload();
        show(
          more > 0
            ? `${seatsWord(more)} added.${chargedToday(previewReady(seen))}`
            : `Team goes to ${seatsWord(seats)} on ${ends}.`,
        );
      },
      (error) => `${problemText(error)} Nothing was charged.`,
    );

  return (
    <Modal
      title="Change seats"
      busy={action.busy}
      onClose={onClose}
      onSubmit={save}
      foot={
        <>
          <Btn quiet onClick={onClose} disabled={action.busy}>
            Cancel
          </Btn>
          <Btn
            primary
            type="submit"
            busy={action.busy}
            disabled={!previewReady(seen)}
          >
            {more > 0
              ? `Add ${seatsWord(more)}`
              : more < 0
                ? `Go to ${seatsWord(seats)}`
                : "Change seats"}
          </Btn>
        </>
      }
    >
      <Labelled group name="Seats">
        <Stepper
          label="Seats"
          value={seats}
          min={least}
          max={max}
          onChange={setSeats}
        />
      </Labelled>
      <p className="hint">
        {more < 0
          ? `All ${seatsWord(sub.quantity)} stay until ${ends}.`
          : `${org.seats.held} are in use, so that's the fewest you can have.`}
      </p>
      {change ? (
        <PreviewQuote
          seen={seen}
          when={when}
          interval={sub.interval}
          at={sub.currentPeriodEnd}
        />
      ) : (
        <Quote lines={[]} total={["Now", cost(sub.quantity)]} />
      )}
      <Problem>
        {action.problem ??
          (seen?.state === "failed" ? seen.problem : undefined)}
      </Problem>
    </Modal>
  );
}
