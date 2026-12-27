import {
  IconCheck,
  IconClock,
  IconCreditCard,
  IconDownload,
  IconMinus,
  IconPlus,
  IconRefresh,
  IconSearch,
  IconSwap,
} from "@shared/ui/Icons";
import type {
  BillingCatalog,
  BillingInterval,
  BillingOverview,
  BillingProductId,
  ChangePreview,
  ChangeWhen,
  Invoice,
  PlanFeature,
  ScheduledChange,
  Subscription,
  SubscriptionChange,
} from "@sikemux/protocol";
import { useCallback, useEffect, useState, type ReactNode } from "react";

import { problemText } from "./api.ts";
import { useClient } from "./client.ts";
import {
  Badge,
  Btn,
  type useToast,
  Card,
  Choices,
  Confirm,
  DataTable,
  EmptyState,
  Page,
  Problem,
  Row,
  Rows,
  Section,
  Segmented,
  Skeleton,
  SkeletonRows,
  SkeletonTable,
  StatusPill,
  Td,
  Tile,
  Tr,
  useAction,
  Who,
  type Column,
} from "./kit/index.ts";
import {
  FEATURE_WORDS,
  money,
  priceOf,
  priceText,
  productOf,
  SHED_WORDS,
} from "./money.ts";
import { formatDay } from "./shared/lib/format";

export const FREE_DURING_PREVIEW = "Free during preview";
export const NOT_OPEN = "Buying is not open yet";
const CARD_NOTE =
  "The payment provider holds the card. We never see its number.";

export type LoadedBill = {
  catalog: BillingCatalog;
  overview: BillingOverview;
  invoices: Invoice[];
  /** When it was read, which decides whether a refund is still open. */
  readAt: number;
};

export type BillLoad =
  | { state: "loading" }
  | { state: "failed"; problem: string }
  | ({ state: "loaded" } & LoadedBill);

export type Show = ReturnType<typeof useToast>;

/** What one payer, the person or an org, is billed. Read again whenever `version` moves. */
export function useBill(version: number, orgId?: string) {
  const client = useClient();
  const [load, setLoad] = useState<BillLoad>({ state: "loading" });
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let current = true;
    const query = orgId ? { org: orgId } : {};
    void (async () => {
      try {
        const routes = await client("see your plan");
        const [catalog, overview, { invoices }] = await Promise.all([
          routes.getBillingCatalog(),
          routes.getBilling(query),
          routes.listInvoices(query),
        ]);
        if (current)
          setLoad({
            state: "loaded",
            catalog,
            overview,
            invoices,
            readAt: Date.now(),
          });
      } catch (error) {
        if (current) setLoad({ state: "failed", problem: problemText(error) });
      }
    })();
    return () => {
      current = false;
    };
  }, [orgId, version, tick, client]);
  const reload = useCallback(() => setTick((n) => n + 1), []);
  return { load, reload };
}

export function usePortal(query: { org?: string }) {
  const client = useClient();
  const action = useAction();
  const open = () =>
    action.run(
      async () => {
        const { url } = await (
          await client("change your card")
        ).getBillingPortal(query);
        location.assign(url);
      },
      (error) => `${problemText(error)} Your card is unchanged.`,
    );
  return { ...action, open };
}

export function useCheckout() {
  const client = useClient();
  const action = useAction();
  const go = (
    start: (
      routes: Awaited<ReturnType<typeof client>>,
    ) => Promise<{ url: string }>,
  ) =>
    action.run(
      async () => {
        const { url } = await start(await client("buy a plan"));
        location.assign(url);
      },
      (error) => `${problemText(error)} Nothing was charged.`,
    );
  return { ...action, go };
}

export function TestMode({ live }: { live: boolean }) {
  return live ? null : <Badge tone="warn">TEST MODE</Badge>;
}

/** What has not ended. The API ends a plan whose payer left, though the provider may not have said so yet. */
export function openSubs(overview: BillingOverview) {
  return overview.subscriptions
    .filter((sub) => sub.status !== "ended")
    .map((sub) =>
      overview.payer === "departed" ? { ...sub, cancelAtPeriodEnd: true } : sub,
    );
}

export function planSubOf({ catalog, overview }: LoadedBill) {
  return openSubs(overview).find(
    (sub) => productOf(catalog, sub.product)?.kind === "plan",
  );
}

export function canPay(overview: BillingOverview) {
  return overview.payer !== "another_owner" && overview.payer !== "departed";
}

/** Whether the payer can change it now: not while it is refunding, cancelled, or holding a change. */
export function mayChange(sub: Subscription, pays: boolean, canBuy: boolean) {
  return (
    pays &&
    canBuy &&
    !sub.refundRequestedAt &&
    !sub.cancelAtPeriodEnd &&
    !heldChange(sub)
  );
}

/** A change asked for at renewal that differs from what is paid now. */
export function heldChange(sub: Subscription): ScheduledChange | undefined {
  const next = sub.atRenewal;
  return next &&
    (next.quantity !== sub.quantity ||
      next.interval !== sub.interval ||
      next.product !== sub.product)
    ? next
    : undefined;
}

export function isRefundable(sub: Subscription | undefined, readAt: number) {
  return Boolean(
    sub &&
    !sub.refundRequestedAt &&
    sub.refundableUntil &&
    Date.parse(sub.refundableUntil) > readAt,
  );
}

export function intervalWord(interval: BillingInterval) {
  return interval === "month" ? "monthly" : "yearly";
}

export function seatsWord(count: number) {
  return `${count} ${count === 1 ? "seat" : "seats"}`;
}

export function countWord(count: number, seats: boolean) {
  return seats ? seatsWord(count) : `${count} ${count === 1 ? "box" : "boxes"}`;
}

export function cardName(card: NonNullable<BillingOverview["card"]>): string {
  const brand = card.brand.charAt(0).toUpperCase() + card.brand.slice(1);
  return `${brand} ending ${card.last4}`;
}

export function cardExpiry(card: NonNullable<BillingOverview["card"]>): string {
  return `${String(card.expMonth).padStart(2, "0")}/${String(card.expYear).slice(-2)}`;
}

/** Billing before it has loaded, in the shape it will take, or that it did not. */
export function BillNotLoaded({
  load,
  reload,
  sub,
  planRows,
  failBody,
}: {
  load: Exclude<BillLoad, { state: "loaded" }>;
  reload: () => void;
  sub: string;
  /** How many rows the plan takes once loaded. */
  planRows: number;
  failBody: string;
}) {
  if (load.state === "loading")
    return (
      <Page narrow title="Billing" sub={sub}>
        <Section label="Plan">
          <SkeletonRows
            rows={planRows}
            end={<Skeleton shape="line" size={96} />}
          />
        </Section>
        <Section label="Payment method" foot={CARD_NOTE}>
          <SkeletonRows rows={1} lead="squircle" />
        </Section>
        <Section label="Invoices">
          <SkeletonTable
            label="Invoices"
            cols={INVOICE_COLS}
            rows={2}
            cells={[{ size: 120 }, { size: 40 }, { size: 56 }, null]}
          />
        </Section>
      </Page>
    );
  return (
    <Page narrow title="Billing" sub={sub}>
      <Card>
        <EmptyState
          title="Billing didn't load"
          actions={
            <Btn small onClick={reload}>
              <IconRefresh size={14} />
              Try again
            </Btn>
          }
        >
          {failBody}
        </EmptyState>
      </Card>
      <Problem>{load.problem}</Problem>
    </Page>
  );
}

export function Stepper({
  value,
  min,
  max,
  onChange,
  label = "How many",
}: {
  value: number;
  min: number;
  max: number;
  onChange: (value: number) => void;
  label?: string;
}) {
  const [typed, setTyped] = useState<string>();
  const settle = () => setTyped(undefined);
  return (
    <span className="stepper">
      <button
        type="button"
        aria-label="Fewer"
        onClick={() => onChange(Math.max(min, value - 1))}
        disabled={value <= min}
      >
        <IconMinus size={14} />
      </button>
      <input
        inputMode="numeric"
        aria-label={label}
        value={typed ?? value}
        onChange={(event) => {
          setTyped(event.target.value);
          const next = Number.parseInt(event.target.value, 10);
          if (Number.isFinite(next))
            onChange(Math.min(max, Math.max(min, next)));
        }}
        onBlur={settle}
        onKeyDown={(event) => {
          // Enter first shows the number that would be bought, if it isn't the one typed.
          if (
            event.key !== "Enter" ||
            typed === undefined ||
            typed.trim() === String(value)
          )
            return;
          event.preventDefault();
          settle();
        }}
      />
      <button
        type="button"
        aria-label="More"
        onClick={() => onChange(Math.min(max, value + 1))}
        disabled={value >= max}
      >
        <IconPlus size={14} />
      </button>
    </span>
  );
}

/** What something costs, line by line; the last can be its total. */
export function Quote({
  lines,
  total,
}: {
  lines: [name: string, value: ReactNode][];
  total?: [name: string, value: ReactNode];
}) {
  return (
    <dl className="quote">
      {lines.map(([name, value]) => (
        <div key={name}>
          <dt>{name}</dt>
          <dd>{value}</dd>
        </div>
      ))}
      {total ? (
        <div className="total">
          <dt>{total[0]}</dt>
          <dd>{total[1]}</dd>
        </div>
      ) : null}
    </dl>
  );
}

export type Preview =
  | { for: string; state: "loading" }
  | { for: string; state: "ready"; preview: ChangePreview }
  | { for: string; state: "failed"; problem: string };

/** What a change would charge, asked once the change has stopped moving: the route shares the change's rate limit. */
export function useChangePreview(
  subId: string,
  change?: SubscriptionChange,
): Preview | undefined {
  const client = useClient();
  const key = change ? JSON.stringify(change) : "";
  const [seen, setSeen] = useState<Preview>();
  useEffect(() => {
    if (!key) return;
    let current = true;
    const timer = setTimeout(() => {
      void (async () => {
        try {
          const preview = await (
            await client("see what the change costs")
          ).previewSubscriptionChange(
            subId,
            JSON.parse(key) as SubscriptionChange,
          );
          if (current) setSeen({ for: key, state: "ready", preview });
        } catch (error) {
          if (current)
            setSeen({ for: key, state: "failed", problem: problemText(error) });
        }
      })();
    }, 450);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [key, subId, client]);
  if (!key) return undefined;
  return seen?.for === key ? seen : { for: key, state: "loading" };
}

export function previewReady(seen?: Preview): ChangePreview | undefined {
  return seen?.state === "ready" ? seen.preview : undefined;
}

export function chargedToday(preview?: ChangePreview) {
  return preview && preview.now.amount > 0
    ? ` ${money(preview.now)} charged today.`
    : "";
}

/** What a change costs, today and from the next bill. */
export function PreviewQuote({
  seen,
  when,
  interval,
  at,
}: {
  seen?: Preview;
  when: ChangeWhen;
  interval: BillingInterval;
  /** The day the next bill is due, shown before the amounts arrive. */
  at: string;
}) {
  if (!seen || seen.state === "failed") return null;
  const preview = previewReady(seen);
  const bone = <Skeleton shape="line" size={96} />;
  const renewal = preview?.renewal;
  const next: [string, ReactNode] = [
    `From ${formatDay(renewal?.at ?? at, "long")}`,
    preview
      ? renewal
        ? `${money(renewal.amount)} a ${interval}`
        : "No more bills"
      : bone,
  ];
  const today: [string, ReactNode] = [
    when === "now" ? "Today, for the rest of this period" : "Today",
    preview ? (preview.now.amount > 0 ? money(preview.now) : "Nothing") : bone,
  ];
  return <Quote lines={[today]} total={next} />;
}

const FEATURE_ICONS: Partial<Record<PlanFeature, ReactNode>> = {
  sync: <IconRefresh size={16} />,
  move_work: <IconSwap size={16} />,
  history_search: <IconSearch size={16} />,
  own_triggers: <IconClock size={16} />,
};

export function FeatureList({ features }: { features: PlanFeature[] }) {
  return (
    <ul className="card features">
      {features.map((feature) => {
        const [name, detail] = FEATURE_WORDS[feature].split(": ");
        return (
          <li key={feature}>
            {FEATURE_ICONS[feature] ?? <IconCheck size={16} />}
            <span>
              {name}
              {detail ? (
                <small>{`${detail.charAt(0).toUpperCase()}${detail.slice(1)}`}</small>
              ) : null}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** The card a payer's plans are charged to, changed on the payment provider's own page. */
export function PaymentMethod({
  card,
  declined,
  query,
}: {
  card?: BillingOverview["card"];
  declined?: boolean;
  query: { org?: string };
}) {
  const portal = usePortal(query);
  return (
    <Section label="Payment method" foot={CARD_NOTE}>
      <Rows>
        <Row
          lead={
            <Tile>
              <IconCreditCard size={15} />
            </Tile>
          }
          name={card ? cardName(card) : "No card yet"}
          detail={card ? `Expires ${cardExpiry(card)}` : undefined}
          end={
            <>
              {declined ? <StatusPill tone="bad">Declined</StatusPill> : null}
              <Btn small busy={portal.busy} onClick={() => void portal.open()}>
                {card ? "Change" : "Add a card"}
              </Btn>
            </>
          }
        />
      </Rows>
      <Problem>{portal.problem}</Problem>
    </Section>
  );
}

const STATUS_WORDS: Record<Invoice["status"], string> = {
  paid: "Paid",
  failed: "Failed",
  refunded: "Refunded",
  disputed: "Disputed",
};

function invoiceWhat(invoice: Invoice, catalog: BillingCatalog): string {
  return invoice.lines
    .map((line) => {
      const product = productOf(catalog, line.product);
      const name = product?.name ?? line.product;
      if (product?.unit === "seat") return seatsWord(line.quantity);
      if (product?.unit === "box" && line.quantity > 1)
        return `${name}, ${line.quantity} boxes`;
      return name;
    })
    .join(" · ");
}

const INVOICE_COLS: Column[] = [
  { name: "Date", width: "minmax(108px, 0.8fr)" },
  { name: "Description", width: "minmax(0, 1.8fr)", from: "mid" },
  { name: "Status", width: "minmax(92px, 0.7fr)", from: "mid" },
  { name: "Amount", width: "minmax(84px, 0.6fr)", end: true },
  { width: "104px" },
];

const STATUS_TONE: Record<Invoice["status"], "ok" | "bad" | undefined> = {
  paid: "ok",
  failed: "bad",
  refunded: undefined,
  disputed: "bad",
};

export function Invoices({
  invoices,
  catalog,
  empty = "The first comes with the first charge.",
}: {
  invoices: Invoice[];
  catalog: BillingCatalog;
  empty?: string;
}) {
  const client = useClient();
  const receipt = useAction();
  const [opening, setOpening] = useState<string>();

  const openReceipt = (id: string) => {
    setOpening(id);
    void receipt.run(
      async () => {
        const { url } = await (
          await client("get the receipt")
        ).getInvoiceReceipt(id);
        location.assign(url);
      },
      (error) => `${problemText(error)} Try the receipt again.`,
    );
  };

  return (
    <Section label="Invoices" count={invoices.length || undefined}>
      {invoices.length === 0 ? (
        <Card>
          <EmptyState title="No invoices yet">{empty}</EmptyState>
        </Card>
      ) : (
        <DataTable label="Invoices" cols={INVOICE_COLS}>
          {invoices.map((invoice) => {
            const what = invoiceWhat(invoice, catalog);
            const status = (
              <StatusPill tone={STATUS_TONE[invoice.status]}>
                {STATUS_WORDS[invoice.status]}
              </StatusPill>
            );
            const day = formatDay(invoice.at, "short");
            return (
              <Tr key={invoice.id}>
                <Td>
                  <Who
                    name={day}
                    phone={
                      <>
                        {what}
                        {invoice.status === "paid" ? null : (
                          <>, {STATUS_WORDS[invoice.status].toLowerCase()}</>
                        )}
                      </>
                    }
                  />
                </Td>
                <Td from="mid">
                  <span className="cut">{what}</span>
                </Td>
                <Td from="mid">{status}</Td>
                <Td end>{money(invoice.total)}</Td>
                <Td end>
                  <Btn
                    quiet
                    small
                    aria-label={`Receipt from ${day}`}
                    busy={receipt.busy && opening === invoice.id}
                    onClick={() => openReceipt(invoice.id)}
                  >
                    <IconDownload size={14} />
                    Receipt
                  </Btn>
                </Td>
              </Tr>
            );
          })}
        </DataTable>
      )}
      <Problem>{receipt.problem}</Problem>
    </Section>
  );
}

export function CancelPlanConfirm({
  sub,
  name,
  onClose,
  reload,
  show,
}: {
  sub: Subscription;
  name: string;
  onClose: () => void;
  reload: () => void;
  show: Show;
}) {
  const client = useClient();
  const action = useAction();
  const ends = formatDay(sub.currentPeriodEnd, "long");
  const resume = async () => {
    await (await client("keep your plan")).resumeSubscription(sub.id);
    reload();
  };

  return (
    <Confirm
      title="Cancel plan?"
      problem={action.problem}
      busy={action.busy}
      label="Cancel plan"
      keep="Keep plan"
      danger
      onCancel={onClose}
      onConfirm={() =>
        void action.run(
          async () => {
            await (await client("cancel your plan")).cancelSubscription(sub.id);
            onClose();
            reload();
            show(`${name} cancelled. It runs until ${ends}.`, resume);
          },
          (error) => `${problemText(error)} It still renews.`,
        )
      }
    >
      <p>
        {`${name} runs until ${ends}, then stops renewing. `}
        {sub.product === "team"
          ? "Invites and org features freeze then; everyone keeps their own hosts and the org keeps its data."
          : "Your hosts and data stay as they are."}
      </p>
    </Confirm>
  );
}

export function RefundConfirm({
  sub,
  catalog,
  onClose,
  reload,
  show,
}: {
  sub: Subscription;
  catalog: BillingCatalog;
  onClose: () => void;
  reload: () => void;
  show: Show;
}) {
  const client = useClient();
  const action = useAction();
  const plan = productOf(catalog, sub.product)?.name ?? sub.product;
  const bought = formatDay(sub.startedAt, "long");
  const amount = sub.refundAmount ? money(sub.refundAmount) : undefined;
  const again =
    productOf(catalog, sub.product)?.kind === "shed" ? "a Shed box" : plan;

  return (
    <Confirm
      title="Ask for a refund?"
      problem={action.problem}
      busy={action.busy}
      label={amount ? `Refund ${amount}` : "Ask for the refund"}
      onCancel={onClose}
      onConfirm={() =>
        void action.run(
          async () => {
            await (await client("ask for a refund")).refundSubscription(sub.id);
            onClose();
            reload();
            show("Refund asked. It takes a few days to come back.");
          },
          (error) =>
            `${problemText(error)} Nothing was refunded. Reload the page to see where ${plan} stands.`,
        )
      }
    >
      <p>
        Ask for a refund of {plan}? Everything paid on it since {bought}
        {amount ? `, ${amount},` : ""} comes back. The payment provider takes a
        few days, and {plan} ends once it has. A refund is given once for each
        plan, so buying {again} again has none.
      </p>
    </Confirm>
  );
}

export type PlanAsk =
  { interval: BillingInterval } | { product: BillingProductId };

export function ChangePlanDialog({
  sub,
  catalog,
  asked,
  onAsk,
  onClose,
  onChanged,
}: {
  sub: Subscription;
  catalog: BillingCatalog;
  asked: PlanAsk;
  onAsk: (asked: PlanAsk) => void;
  onClose: () => void;
  onChanged: (text: string) => void;
}) {
  const client = useClient();
  const action = useAction();
  const from = productOf(catalog, sub.product);
  const name = from?.name ?? sub.product;
  const ends = formatDay(sub.currentPeriodEnd, "long");
  const to = "product" in asked ? productOf(catalog, asked.product) : from;
  const interval = "interval" in asked ? asked.interval : sub.interval;
  const larger =
    (priceOf(to, "month")?.amount ?? 0) > (priceOf(from, "month")?.amount ?? 0);
  const when: ChangeWhen = larger ? "now" : "renewal";
  const change: SubscriptionChange | undefined =
    "interval" in asked
      ? { interval, when: "renewal" }
      : to && to.id !== sub.product
        ? { product: to.id, when }
        : undefined;
  const seen = useChangePreview(sub.id, change);
  const toName = to?.name ?? sub.product;
  const sizes = catalog.products.filter(
    (product) => product.kind === "shed" && priceOf(product, sub.interval),
  );
  const title =
    "interval" in asked
      ? `Pay ${intervalWord(interval)}?`
      : `Change ${name} size`;

  return (
    <Confirm
      title={title}
      problem={
        action.problem ?? (seen?.state === "failed" ? seen.problem : undefined)
      }
      busy={action.busy}
      unchanged={!previewReady(seen)}
      label={
        "interval" in asked
          ? `Go ${intervalWord(interval)} at renewal`
          : when === "now"
            ? `Move to ${toName}`
            : `Move to ${toName} at renewal`
      }
      onCancel={() => {
        action.clear();
        onClose();
      }}
      onConfirm={() =>
        void action.run(
          async () => {
            if (!change) return;
            const preview = previewReady(seen);
            await (
              await client("change your plan")
            ).changeSubscription(sub.id, change);
            onClose();
            onChanged(
              "interval" in asked
                ? `${name} goes ${intervalWord(interval)} on ${ends}.`
                : when === "now"
                  ? `${name} is now ${toName}.${chargedToday(preview)}`
                  : `${name} becomes ${toName} on ${ends}.`,
            );
          },
          (error) => `${problemText(error)} Nothing was charged.`,
        )
      }
    >
      {"product" in asked ? (
        <Choices
          label="Box size"
          value={asked.product}
          onChange={(product) => onAsk({ product })}
          options={sizes.map((size) => ({
            value: size.id,
            name: size.name,
            detail: [priceText(size, sub.interval), SHED_WORDS[size.id]?.line]
              .filter(Boolean)
              .join(" · "),
          }))}
        />
      ) : null}
      {change ? (
        <>
          <PreviewQuote
            seen={seen}
            when={change.when ?? "now"}
            interval={interval}
            at={sub.currentPeriodEnd}
          />
          {change.when === "renewal" && "product" in asked ? (
            <p className="hint">It stays {name} until then.</p>
          ) : null}
        </>
      ) : (
        <p className="hint">
          A larger box starts today; a smaller one at renewal.
        </p>
      )}
    </Confirm>
  );
}

export function ShedBox({
  sub,
  catalog,
  canBuy,
  pays,
  reload,
  show,
}: {
  sub: Subscription;
  catalog: BillingCatalog;
  canBuy: boolean;
  pays: boolean;
  reload: () => void;
  show: Show;
}) {
  const client = useClient();
  const keepAction = useAction();
  const [asked, setAsked] = useState<PlanAsk>();
  const product = productOf(catalog, sub.product);
  const name = product?.name ?? sub.product;
  const refunding = !!sub.refundRequestedAt;
  const open = mayChange(sub, pays, canBuy);
  const held = heldChange(sub);
  const ends = formatDay(sub.currentPeriodEnd, "long");

  const becomes = held
    ? [
        held.product !== sub.product
          ? productOf(catalog, held.product)?.name
          : undefined,
        held.quantity !== sub.quantity
          ? countWord(held.quantity, false)
          : undefined,
        held.interval !== sub.interval
          ? intervalWord(held.interval)
          : undefined,
      ]
        .filter(Boolean)
        .join(", ")
    : undefined;

  const price = priceOf(product, sub.interval);
  const cycles = (["month", "year"] as const).flatMap((interval) => {
    const unit = priceOf(product, interval);
    return unit
      ? [
          {
            value: interval,
            name: `${interval === "month" ? "Monthly" : "Yearly"} · ${money(unit, { cents: false })}`,
          },
        ]
      : [];
  });

  return (
    <>
      <Row
        wrap
        name={name}
        detail={
          [
            sub.quantity > 1 ? countWord(sub.quantity, false) : undefined,
            refunding
              ? "Ends when its refund is paid"
              : held && becomes
                ? `Becomes ${becomes} from ${ends}`
                : open
                  ? cycles.length === 1 && price
                    ? `${money(price, { cents: false })} a ${sub.interval}${sub.quantity > 1 ? " each" : ""}`
                    : undefined
                  : intervalWord(sub.interval),
          ]
            .filter(Boolean)
            .join(", ") || undefined
        }
        end={
          open ? (
            <>
              {cycles.length > 1 ? (
                <Segmented
                  label={`How ${name} is billed`}
                  value={
                    asked && "interval" in asked ? asked.interval : sub.interval
                  }
                  onChange={(interval) =>
                    setAsked(
                      interval === sub.interval ? undefined : { interval },
                    )
                  }
                  options={cycles}
                />
              ) : null}
              <Btn small onClick={() => setAsked({ product: sub.product })}>
                Change size
              </Btn>
            </>
          ) : held && pays ? (
            <Btn
              small
              busy={keepAction.busy}
              onClick={() =>
                void keepAction.run(
                  async () => {
                    await (
                      await client("keep your plan as it is")
                    ).changeSubscription(sub.id, {
                      product: sub.product,
                      interval: sub.interval,
                      quantity: sub.quantity,
                    });
                    reload();
                    show(`${name} renews as it is now.`);
                  },
                  (error) =>
                    `${problemText(error)} The change still happens on ${ends}.`,
                )
              }
            >
              Keep {name}
            </Btn>
          ) : null
        }
      >
        {keepAction.problem ? <Problem>{keepAction.problem}</Problem> : null}
      </Row>
      {asked ? (
        <ChangePlanDialog
          sub={sub}
          catalog={catalog}
          asked={asked}
          onAsk={setAsked}
          onClose={() => setAsked(undefined)}
          onChanged={(text) => {
            reload();
            show(text);
          }}
        />
      ) : null}
    </>
  );
}
