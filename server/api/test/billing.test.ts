import { randomUUID } from "node:crypto";

import type { BillingProductId, PlanFeature } from "@sikemux/protocol";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";

import { applyProviderEvents } from "../src/billing/apply.ts";
import { StandInProvider } from "../src/billing/stand-in.ts";
import type {
  ProviderEvent,
  ProviderRequest,
} from "../src/billing/provider.ts";
import type { Database } from "../src/db.ts";
import { RateLimiter } from "../src/limits.ts";
import { caller, emptyTables, migratedDatabase } from "./accounts.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const FREE: PlanFeature[] = [
  "sync",
  "move_work",
  "history_search",
  "own_triggers",
];
const TEAM: PlanFeature[] = [
  ...FREE,
  "org_hosts",
  "org_shared_setup",
  "org_model_keys",
  "org_github",
  "org_bot_triggers",
  "chat_handover",
  "org_roles",
  "org_policy",
];

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let call: ReturnType<typeof caller>;
let delivered: ProviderRequest[];
let provider: StandInProvider;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

afterAll(() => drop());

function start(live: boolean) {
  provider = new StandInProvider("https://api.sikemux.com");
  app = testApp(database, new RateLimiter(), { billing: { provider, live } });
  call = caller(app);
  delivered = [];
  provider.deliverTo(async (request) => {
    delivered.push(request);
    await webhook(request);
  });
}

async function webhook(request: ProviderRequest) {
  const response = await app.request("/v1/billing/provider", {
    method: "POST",
    headers: {
      "x-stand-in-signature": request.header("x-stand-in-signature") ?? "",
    },
    body: request.body,
  });
  expect(response.status).toBe(204);
}

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query("truncate orgs, billing_events cascade");
  start(true);
});

async function person(userId: string, { staff = true } = {}) {
  await database.db.insertInto("users").values({ id: userId }).execute();
  await database.db
    .updateTable("users")
    .set({ staff })
    .where("id", "=", userId)
    .execute();
  return sessionToken(userId);
}

/** A checkout the API opened, as POST /checkout records it. */
async function opened(
  provider: string,
  providerCheckoutId: string,
  customerId: string,
  openedBy: string,
  providerCustomerId: string,
  product: BillingProductId,
) {
  await database.db
    .insertInto("billing_checkouts")
    .values({
      provider,
      provider_checkout_id: providerCheckoutId,
      customer_id: customerId,
      opened_by: openedBy,
      provider_customer_id: providerCustomerId,
      product,
      interval: "month",
      quantity: 1,
    })
    .execute();
}

async function org(ownerId: string, members: string[] = []) {
  const { id } = await database.db
    .insertInto("orgs")
    .values({ name: "Acme", created_by: ownerId })
    .returning("id")
    .executeTakeFirstOrThrow();
  await database.db
    .insertInto("org_users")
    .values([
      { org_id: id, user_id: ownerId, role: "owner", invited_by: null },
      ...members.map((user_id) => ({
        org_id: id,
        user_id,
        role: "user" as const,
        invited_by: ownerId,
      })),
    ])
    .execute();
  return id;
}

async function buy(
  token: string,
  product: BillingProductId,
  {
    quantity = 1,
    interval = "month",
    orgId,
  }: {
    quantity?: number;
    interval?: "month" | "year";
    orgId?: string;
  } = {},
) {
  const response = await call("/v1/billing/checkout", token, {
    method: "POST",
    json: { product, interval, quantity, ...(orgId ? { orgId } : {}) },
  });
  expect(response.status).toBe(200);
  const { url } = await body(response, "Checkout");
  const paid = await app.request(new URL(url).pathname);
  expect(paid.status).toBe(303);
}

async function overview(token: string, orgId?: string) {
  const response = await call(
    `/v1/billing${orgId ? `?org=${orgId}` : ""}`,
    token,
  );
  expect(response.status).toBe(200);
  return body(response, "BillingOverview");
}

const DAY_MS = 24 * 60 * 60_000;
const noCall = () =>
  Promise.reject(new Error("no call to the provider was expected"));

/** A Team plan of 3 seats, halfway through its month. */
async function halfwayTeam() {
  const owner = await person("user_owner");
  const orgId = await org("user_owner");
  await buy(owner, "team", { quantity: 3, orgId });
  await database.db
    .updateTable("subscriptions")
    .set({ current_period_end: new Date(Date.now() + 15 * DAY_MS) })
    .execute();
  const [subscription] = (await overview(owner, orgId)).subscriptions;
  const change = (json: object) =>
    call(`/v1/billing/subscriptions/${subscription?.id}`, owner, {
      method: "PATCH",
      json,
    });
  const paid = async () =>
    (
      await body(
        await call(`/v1/billing/invoices?org=${orgId}`, owner),
        "InvoiceList",
      )
    ).invoices;
  const held = async () => (await overview(owner, orgId)).subscriptions[0];
  return { change, paid, held };
}

async function invoices(token: string) {
  return (await body(await call("/v1/billing/invoices", token), "InvoiceList"))
    .invoices;
}

describe("what each plan allows", () => {
  it("gives Free its solo features and Team its org features", async () => {
    const ada = await person("user_ada");
    const { allowance } = await overview(ada);
    expect(allowance.plan).toBe("free");
    expect(allowance.features.toSorted()).toEqual(FREE.toSorted());
    expect(allowance.boxes).toEqual([]);
    const account = await body(await call("/v1/account", ada), "Account");
    expect(account.plan).toBe("free");
  });

  it("shows the card a payer pays with and nothing for a payer without one", async () => {
    const ada = await person("user_ada");
    expect((await overview(ada)).card).toBeUndefined();
    await buy(ada, "shed");
    expect((await overview(ada)).card).toMatchObject({
      brand: "visa",
      last4: "4242",
    });
  });

  it("gives Team's features to everyone holding a seat", async () => {
    const owner = await person("user_owner");
    const member = await person("user_member", { staff: false });
    const orgId = await org("user_owner", ["user_member"]);
    await buy(owner, "team", { quantity: 3, orgId });

    const { allowance } = await overview(owner, orgId);
    expect(allowance.plan).toBe("team");
    expect(allowance.features.toSorted()).toEqual(TEAM.toSorted());

    const seat = (await overview(member)).allowance;
    expect(seat.plan).toBe("team");
    expect(seat.seatOrgs).toEqual([orgId]);
    expect(seat.features.toSorted()).toEqual(TEAM.toSorted());
    const account = await body(await call("/v1/account", member), "Account");
    expect(account.plan).toBe("team");
  });

  it("counts the Shed boxes bought, on any plan", async () => {
    const ada = await person("user_ada");
    await buy(ada, "shed_always_on", { quantity: 2, interval: "year" });
    const { allowance } = await overview(ada);
    expect(allowance.plan).toBe("free");
    expect(allowance.boxes).toEqual([
      { product: "shed_always_on", quantity: 2 },
    ]);
    expect((await invoices(ada))[0]?.total).toEqual({
      amount: 2 * 29_000,
      currency: "usd",
    });
  });

  it("allows everyone everything and answers only staff until billing is live", async () => {
    start(false);
    const ada = await person("user_ada");
    const { allowance, live } = await overview(ada);
    expect(live).toBe(false);
    expect(allowance.plan).toBe("free");
    expect(allowance.features.toSorted()).toEqual(TEAM.toSorted());
    const outsider = await person("user_out", { staff: false });
    expect((await call("/v1/billing", outsider)).status).toBe(404);
    expect((await call("/v1/billing/catalog", outsider)).status).toBe(404);
  });

  it("sells the Shed only to staff, even when live", async () => {
    const outsider = await person("user_out", { staff: false });
    const response = await call("/v1/billing/checkout", outsider, {
      method: "POST",
      json: { product: "shed", interval: "month", quantity: 1 },
    });
    expect(response.status).toBe(409);
  });
});

describe("refunds", () => {
  it("refunds a first payment in full and ends the plan", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const orgInvoices = async () =>
      (
        await body(
          await call(`/v1/billing/invoices?org=${orgId}`, owner),
          "InvoiceList",
        )
      ).invoices;
    const [first] = await orgInvoices();
    expect(first).toMatchObject({
      status: "paid",
      total: { amount: 2000, currency: "usd" },
    });
    expect(first?.refundableUntil).toBeDefined();

    const response = await call(
      `/v1/billing/invoices/${first?.id}/refund`,
      owner,
      { method: "POST" },
    );
    expect(response.status).toBe(200);
    expect(await body(response, "Invoice")).toMatchObject({
      status: "refunded",
      total: { amount: 2000 },
    });
    const { allowance, subscriptions } = await overview(owner, orgId);
    expect(allowance.plan).toBe("free");
    expect(subscriptions[0]?.status).toBe("ended");
  });

  it("waits for a provider that approves refunds later", async () => {
    provider.holdRefunds = true;
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const orgInvoices = async () =>
      (
        await body(
          await call(`/v1/billing/invoices?org=${orgId}`, owner),
          "InvoiceList",
        )
      ).invoices;
    const [first] = await orgInvoices();
    const refund = () =>
      call(`/v1/billing/invoices/${first?.id}/refund`, owner, {
        method: "POST",
      });
    const asked = await body(await refund(), "Invoice");
    expect(asked.status).toBe("paid");
    expect(asked.refundRequestedAt).toBeDefined();
    expect(asked.refundableUntil).toBeUndefined();
    expect((await refund()).status).toBe(200);
    expect((await overview(owner, orgId)).allowance.plan).toBe("team");

    await provider.approveRefunds();
    const [after] = await orgInvoices();
    expect(after).toMatchObject({
      status: "refunded",
      total: { amount: 2000 },
    });
    expect(after?.refundRequestedAt).toBeUndefined();
    expect((await overview(owner, orgId)).allowance.plan).toBe("free");
  });

  it("refuses a plan's refund 7 days after its first payment", async () => {
    const ada = await person("user_ada");
    await buy(ada, "shed");
    const [subscription] = (await overview(ada)).subscriptions;
    const changed = await call(
      `/v1/billing/subscriptions/${subscription?.id}`,
      ada,
      { method: "PATCH", json: { interval: "year" } },
    );
    expect(changed.status).toBe(200);
    const [later, first] = (await invoices(ada)).map((invoice) => invoice.id);
    expect((await invoices(ada))[0]?.refundableUntil).toBeUndefined();
    const refund = (id: string) =>
      call(`/v1/billing/invoices/${id}/refund`, ada, { method: "POST" });

    await database.db
      .updateTable("invoices")
      .set({ at: new Date(Date.now() - 8 * 24 * 60 * 60_000) })
      .where("id", "=", first ?? "")
      .execute();
    expect((await refund(later ?? "")).status).toBe(409);
    expect((await refund(first ?? "")).status).toBe(409);
    expect((await overview(ada)).subscriptions[0]?.status).toBe("active");
  });

  it("ends a plan resumed while its refund waits, once the refund is paid", async () => {
    provider.holdRefunds = true;
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const [first] = (
      await body(
        await call(`/v1/billing/invoices?org=${orgId}`, owner),
        "InvoiceList",
      )
    ).invoices;
    const [held] = (await overview(owner, orgId)).subscriptions;
    const refund = await call(
      `/v1/billing/invoices/${first?.id}/refund`,
      owner,
      {
        method: "POST",
      },
    );
    expect(refund.status).toBe(200);
    const resumed = await call(
      `/v1/billing/subscriptions/${held?.id}/resume`,
      owner,
      { method: "POST" },
    );
    await provider.approveRefunds();

    const after = await overview(owner, orgId);
    expect(after.allowance.plan).toBe("free");
    expect(after.subscriptions[0]?.status).toBe("ended");
    const lastWord = delivered
      .flatMap((request) => JSON.parse(request.body) as ProviderEvent[])
      .findLast(
        (event) =>
          event.type === "subscription.changed" ||
          event.type === "subscription.ended",
      );
    const stopsAtProvider =
      lastWord?.type === "subscription.ended" ||
      (lastWord?.type === "subscription.changed" &&
        lastWord.subscription.cancelAtPeriodEnd);
    const cancel = await call(
      `/v1/billing/subscriptions/${held?.id}/cancel`,
      owner,
      { method: "POST" },
    );
    expect({
      resumed: resumed.status,
      stopsAtProvider,
      cancel: cancel.status,
    }).toEqual({ resumed: 409, stopsAtProvider: true, cancel: 409 });
  });

  it("ends a box refunded after it was swapped for another size", async () => {
    const ada = await person("user_ada");
    await buy(ada, "shed");
    const [held] = (await overview(ada)).subscriptions;
    const swapped = await call(`/v1/billing/subscriptions/${held?.id}`, ada, {
      method: "PATCH",
      json: { product: "shed_large" },
    });
    expect(swapped.status).toBe(200);
    const first = (await invoices(ada)).find(
      (invoice) => invoice.reason === "first_payment",
    );
    const refunded = await body(
      await call(`/v1/billing/invoices/${first?.id}/refund`, ada, {
        method: "POST",
      }),
      "Invoice",
    );
    const after = (await overview(ada)).subscriptions[0];
    expect({
      refund: refunded.status,
      box: after?.status,
      endsAtPeriodEnd: after?.cancelAtPeriodEnd,
    }).toEqual({ refund: "refunded", box: "ended", endsAtPeriodEnd: true });
  });

  it("refunds a plan once, not again when it is bought again", async () => {
    const ada = await person("user_ada");
    const statuses: number[] = [];
    for (let round = 0; round < 2; round += 1) {
      await buy(ada, "shed");
      const first = (await invoices(ada)).find(
        (invoice) => invoice.status === "paid",
      );
      statuses.push(
        (
          await call(`/v1/billing/invoices/${first?.id}/refund`, ada, {
            method: "POST",
          })
        ).status,
      );
    }
    const all = await invoices(ada);
    expect({
      statuses,
      refunded: all.filter((invoice) => invoice.status === "refunded").length,
    }).toEqual({ statuses: [200, 409], refunded: 1 });
  });

  it("returns what was paid for seats added in a plan's first days", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const [held] = (await overview(owner, orgId)).subscriptions;
    const more = await call(`/v1/billing/subscriptions/${held?.id}`, owner, {
      method: "PATCH",
      json: { quantity: 10 },
    });
    expect(more.status).toBe(200);
    const orgInvoices = async () =>
      (
        await body(
          await call(`/v1/billing/invoices?org=${orgId}`, owner),
          "InvoiceList",
        )
      ).invoices;
    const first = (await orgInvoices()).find(
      (invoice) => invoice.reason === "first_payment",
    );
    const refund = await call(
      `/v1/billing/invoices/${first?.id}/refund`,
      owner,
      {
        method: "POST",
      },
    );
    expect(refund.status).toBe(200);
    const after = await orgInvoices();
    expect({
      plan: (await overview(owner, orgId)).subscriptions[0]?.status,
      keptCents: after
        .filter((invoice) => invoice.status === "paid")
        .reduce((sum, invoice) => sum + invoice.total.amount, 0),
    }).toEqual({ plan: "ended", keptCents: 0 });
  });

  it("refuses someone else's invoice as if it were not there", async () => {
    const ada = await person("user_ada");
    const bob = await person("user_bob");
    await buy(ada, "shed");
    const [invoice] = await invoices(ada);
    const response = await call(
      `/v1/billing/invoices/${invoice?.id}/refund`,
      bob,
      {
        method: "POST",
      },
    );
    expect(response.status).toBe(404);
    const receipt = await call(
      `/v1/billing/invoices/${invoice?.id}/receipt`,
      bob,
    );
    expect(receipt.status).toBe(404);
  });
});

describe("the provider's events", () => {
  it("keeps a plan paid when its lapse notice arrives after the payment that cured it", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const sub = await database.db
      .selectFrom("subscriptions")
      .select("provider_subscription_id")
      .executeTakeFirstOrThrow();
    const failedAt = new Date(Date.now() + 60_000);
    const paidAt = new Date(Date.now() + 120_000);
    const payment = {
      providerSubscriptionId: sub.provider_subscription_id,
      lines: [{ product: "team" as const, quantity: 1 }],
      reason: "renewal" as const,
      total: { amount: 2000, currency: "usd" },
    };
    await applyProviderEvents(
      database.db,
      provider,
      [
        {
          eventId: "evt_failed",
          at: failedAt,
          type: "payment.failed",
          providerPaymentId: "pay_try_1",
          ...payment,
        },
        {
          eventId: "evt_paid",
          at: paidAt,
          type: "payment.made",
          providerPaymentId: "pay_try_2",
          ...payment,
        },
        {
          eventId: "evt_lapsed",
          at: failedAt,
          type: "subscription.lapsed",
          providerSubscriptionId: sub.provider_subscription_id,
        },
      ],
      log,
    );
    expect((await overview(owner, orgId)).allowance.plan).toBe("team");
  });

  it("changes nothing when an event comes again", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 2, orgId });
    const [subscription] = (await overview(owner, orgId)).subscriptions;
    await call(`/v1/billing/subscriptions/${subscription?.id}`, owner, {
      method: "PATCH",
      json: { quantity: 5 },
    });
    const before = await database.pool.query(
      "select (select count(*) from invoices) as invoices, (select count(*) from events) as events, (select quantity from subscriptions) as quantity",
    );

    for (const request of delivered) await webhook(request);

    const after = await database.pool.query(
      "select (select count(*) from invoices) as invoices, (select count(*) from events) as events, (select quantity from subscriptions) as quantity",
    );
    expect(after.rows).toEqual(before.rows);
    expect(before.rows[0].quantity).toBe(5);
  });

  it("keeps a row for each product a provider holds under one subscription", async () => {
    await person("user_ada");
    const { id: customerId } = await database.db
      .insertInto("billing_customers")
      .values({ user_id: "user_ada", provider: "boxes" })
      .returning("id")
      .executeTakeFirstOrThrow();
    await opened(
      "boxes",
      "chk_boxes",
      customerId,
      "user_ada",
      "cus_boxes",
      "shed",
    );
    const at = new Date();
    const subscription = {
      providerSubscriptionId: "sub_boxes",
      interval: "month" as const,
      currentPeriodEnd: new Date(at.getTime() + 30 * DAY_MS),
      cancelAtPeriodEnd: false,
    };
    const later = (minutes: number) =>
      new Date(at.getTime() + minutes * 60_000);
    await applyProviderEvents(
      database.db,
      {
        name: "boxes",
        eventRetrySpanMs: provider.eventRetrySpanMs,
        cancel: noCall,
        refund: noCall,
      },
      [
        {
          eventId: "evt_1",
          at,
          type: "subscription.started",
          providerCheckoutId: "chk_boxes",
          openedByBuyer: false,
          providerCustomerId: "cus_boxes",
          subscription: {
            ...subscription,
            items: [{ product: "shed", quantity: 1 }],
          },
        },
        {
          eventId: "evt_1b",
          at: later(0.5),
          type: "subscription.changed",
          subscription: {
            ...subscription,
            items: [
              { product: "shed", quantity: 1 },
              { product: "shed_large", quantity: 2 },
            ],
          },
        },
        {
          eventId: "evt_2",
          at: later(1),
          type: "subscription.changed",
          subscription: {
            ...subscription,
            items: [{ product: "shed_large", quantity: 3 }],
          },
        },
        {
          eventId: "evt_3",
          at: later(2),
          type: "subscription.lapsed",
          providerSubscriptionId: "sub_boxes",
        },
      ],
      log,
    );
    const rows = await database.db
      .selectFrom("subscriptions")
      .select(["product", "quantity", "status"])
      .orderBy("product")
      .execute();
    expect(rows).toEqual([
      { product: "shed", quantity: 1, status: "ended" },
      { product: "shed_large", quantity: 3, status: "lapsed" },
    ]);
  });

  it("refuses an event that is not signed", async () => {
    const response = await app.request("/v1/billing/provider", {
      method: "POST",
      headers: { "x-stand-in-signature": "00" },
      body: "[]",
    });
    expect(response.status).toBe(401);
  });

  it("still ends a second plan when the API stopped before telling the provider", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const held = await database.db
      .selectFrom("billing_customers")
      .select(["id", "provider_customer_id"])
      .executeTakeFirstOrThrow();
    await opened(
      "stand-in",
      "chk_second",
      held.id,
      "user_owner",
      held.provider_customer_id ?? "",
      "team",
    );
    const at = new Date();
    const second = {
      eventId: "evt_second_plan",
      at,
      type: "subscription.started" as const,
      providerCheckoutId: "chk_second",
      openedByBuyer: false,
      providerCustomerId: held.provider_customer_id ?? "",
      subscription: {
        providerSubscriptionId: "sub_second",
        items: [{ product: "team" as const, quantity: 1 }],
        interval: "month" as const,
        currentPeriodEnd: new Date(at.getTime() + 30 * DAY_MS),
        cancelAtPeriodEnd: false,
      },
    };
    await new Promise<void>((stopped) => {
      void applyProviderEvents(
        database.db,
        {
          name: "stand-in",
          eventRetrySpanMs: provider.eventRetrySpanMs,
          refund: noCall,
          cancel: () => {
            stopped();
            return new Promise<void>(() => {});
          },
        },
        [second],
        log,
      );
    });

    const cancel = vi.fn(() => Promise.resolve());
    await applyProviderEvents(
      database.db,
      {
        name: "stand-in",
        eventRetrySpanMs: provider.eventRetrySpanMs,
        refund: noCall,
        cancel,
      },
      [second],
      log,
    );
    expect(cancel).toHaveBeenCalledOnce();
  });

  it("keeps a payment that arrives a day late, ahead of its subscription", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 1, orgId });
    const held = await database.db
      .selectFrom("billing_customers")
      .select(["id", "provider_customer_id"])
      .executeTakeFirstOrThrow();
    await database.pool.query("truncate subscriptions, invoices cascade");
    await opened(
      "stand-in",
      "chk_late",
      held.id,
      "user_owner",
      held.provider_customer_id ?? "",
      "team",
    );
    const at = new Date(Date.now() - 25 * 60 * 60_000);
    const paid = {
      eventId: "evt_late_paid",
      at,
      type: "payment.made" as const,
      providerPaymentId: "pay_late",
      providerSubscriptionId: "sub_late",
      lines: [{ product: "team" as const, quantity: 1 }],
      reason: "first_payment" as const,
      total: { amount: 2000, currency: "usd" },
    };
    await expect(
      applyProviderEvents(database.db, provider, [paid], log),
    ).rejects.toThrow();
    await applyProviderEvents(
      database.db,
      provider,
      [
        {
          eventId: "evt_late_started",
          at,
          type: "subscription.started",
          providerCheckoutId: "chk_late",
          openedByBuyer: false,
          providerCustomerId: held.provider_customer_id ?? "",
          subscription: {
            providerSubscriptionId: "sub_late",
            items: [{ product: "team", quantity: 1 }],
            interval: "month",
            currentPeriodEnd: new Date(at.getTime() + 30 * DAY_MS),
            cancelAtPeriodEnd: false,
          },
        },
        paid,
      ],
      log,
    );
    const orgInvoices = (
      await body(
        await call(`/v1/billing/invoices?org=${orgId}`, owner),
        "InvoiceList",
      )
    ).invoices;
    expect({
      plan: (await overview(owner, orgId)).allowance.plan,
      invoices: orgInvoices.length,
    }).toEqual({ plan: "team", invoices: 1 });
  });

  it("ends a subscription that did not come from the app's checkout, and answers its event", async () => {
    const at = new Date();
    const refs = ["", "not-a-checkout", randomUUID(), `chk_${randomUUID()}`];
    const cancel = vi.fn(() => Promise.resolve());
    const refund = vi.fn(() => Promise.resolve());
    await applyProviderEvents(
      database.db,
      {
        name: "stand-in",
        eventRetrySpanMs: provider.eventRetrySpanMs,
        cancel,
        refund,
      },
      refs.map((providerCheckoutId, index) => ({
        eventId: `evt_stray_${index}`,
        at,
        type: "subscription.started" as const,
        providerCheckoutId,
        openedByBuyer: true,
        providerCustomerId: "cus_stray",
        providerPaymentId: `pay_stray_${index}`,
        subscription: {
          providerSubscriptionId: `sub_stray_${index}`,
          items: [{ product: "shed_large" as const, quantity: 1 }],
          interval: "month" as const,
          currentPeriodEnd: new Date(at.getTime() + 30 * DAY_MS),
          cancelAtPeriodEnd: false,
        },
      })),
      log,
    );
    expect({
      cancelled: cancel.mock.calls.length,
      refunded: refund.mock.calls.length,
    }).toEqual({ cancelled: 4, refunded: 4 });
  });

  it("refunds and ends a checkout paid after its org was deleted", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    const response = await call("/v1/billing/checkout", owner, {
      method: "POST",
      json: { product: "team", interval: "month", quantity: 3, orgId },
    });
    const { url } = await body(response, "Checkout");
    await database.db.deleteFrom("orgs").where("id", "=", orgId).execute();
    const cancel = vi.spyOn(provider, "cancel");
    const refund = vi.spyOn(provider, "refund");
    expect((await app.request(new URL(url).pathname)).status).toBe(303);
    const { rows } = await database.pool.query(
      "select (select count(*)::int from subscriptions) as subscriptions, (select count(*)::int from invoices) as invoices",
    );
    expect({
      known: rows[0],
      cancelled: cancel.mock.calls.length,
      refunded: refund.mock.calls.length,
    }).toEqual({
      known: { subscriptions: 0, invoices: 0 },
      cancelled: 1,
      refunded: 1,
    });
  });
});

describe("prices", () => {
  it("refuses a checkout that names its own amount", async () => {
    const ada = await person("user_ada");
    const response = await call("/v1/billing/checkout", ada, {
      method: "POST",
      json: { product: "shed", interval: "month", quantity: 1, amount: 1 },
    });
    expect(response.status).toBe(400);
  });

  it("charges the catalog's price for what was bought", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 3, orgId });
    const response = await call(`/v1/billing/invoices?org=${orgId}`, owner);
    const { invoices: paid } = await body(response, "InvoiceList");
    expect(paid).toMatchObject([
      {
        lines: [{ product: "team", quantity: 3 }],
        reason: "first_payment",
        total: { amount: 6000, currency: "usd" },
      },
    ]);
  });

  it("charges for added seats only for the rest of the period", async () => {
    const { change, paid } = await halfwayTeam();
    expect(
      await body(await change({ quantity: 5 }), "Subscription"),
    ).toMatchObject({
      quantity: 5,
    });
    const [added] = await paid();
    expect(added).toMatchObject({
      lines: [{ product: "team", quantity: 5 }],
      reason: "change",
    });
    expect(added?.total.amount).toBeGreaterThan(1800);
    expect(added?.total.amount).toBeLessThan(2200);
  });

  it("changes nothing when the payment for a change fails", async () => {
    const { change, paid, held } = await halfwayTeam();
    provider.declineChanges = true;
    const response = await change({ quantity: 5 });
    expect(response.status).toBe(409);
    const [failed] = await paid();
    expect(failed).toMatchObject({ status: "failed", reason: "change" });
    expect((await held())?.quantity).toBe(3);
  });

  it("charges nothing for a change at renewal until the period ends", async () => {
    const { change, paid, held } = await halfwayTeam();
    provider.declineChanges = true;
    const response = await change({ quantity: 5, when: "renewal" });
    expect(await body(response, "Subscription")).toMatchObject({
      quantity: 3,
      atRenewal: { product: "team", interval: "month", quantity: 5 },
    });
    expect(await paid()).toHaveLength(1);
    expect((await held())?.quantity).toBe(3);
  });

  it("lets only the org's owner buy for it", async () => {
    await person("user_owner");
    const member = await person("user_member");
    const orgId = await org("user_owner", ["user_member"]);
    const response = await call("/v1/billing/checkout", member, {
      method: "POST",
      json: { product: "team", interval: "month", quantity: 2, orgId },
    });
    expect(response.status).toBe(403);
  });
});

describe("seats", () => {
  it("refuses a Team checkout for fewer seats than the org's members", async () => {
    const owner = await person("user_owner");
    for (const id of ["user_b", "user_c", "user_d", "user_e"]) await person(id);
    const orgId = await org("user_owner", [
      "user_b",
      "user_c",
      "user_d",
      "user_e",
    ]);
    const response = await call("/v1/billing/checkout", owner, {
      method: "POST",
      json: { product: "team", interval: "month", quantity: 1, orgId },
    });
    expect(response.status).toBe(409);
    expect(delivered).toHaveLength(0);
  });

  it("holds a cut at renewal against invites from the moment it is taken", async () => {
    const owner = await person("user_owner");
    const orgId = await org("user_owner");
    await buy(owner, "team", { quantity: 5, orgId });
    const [held] = (await overview(owner, orgId)).subscriptions;
    const cut = await call(`/v1/billing/subscriptions/${held?.id}`, owner, {
      method: "PATCH",
      json: { quantity: 1, when: "renewal" },
    });
    expect(cut.status).toBe(200);
    const invited = await call(`/v1/orgs/${orgId}/invites`, owner, {
      method: "POST",
      json: { role: "user" },
    });
    expect(invited.status).toBe(409);
  });
});
