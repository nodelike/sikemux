import type {
  Allowance,
  BillingProductId,
  PlanId,
  ShedBoxes,
} from "@sikemux/protocol";
import type { Kysely } from "kysely";

import type { Tables } from "../db.ts";
import { ALL_FEATURES, featuresOf, product } from "./catalog.ts";
import { mayUseTeam, teamActive, teamPaid } from "./team.ts";

type Payer = { userId: string } | { orgId: string };

/** The products a payer pays for now, with their quantities. */
async function paidFor(db: Kysely<Tables>, payer: Payer) {
  return db
    .selectFrom("subscriptions")
    .innerJoin(
      "billing_customers",
      "billing_customers.id",
      "subscriptions.customer_id",
    )
    .select(["subscriptions.product", "subscriptions.quantity"])
    .where("subscriptions.status", "=", "active")
    .where(
      "userId" in payer
        ? "billing_customers.user_id"
        : "billing_customers.org_id",
      "=",
      "userId" in payer ? payer.userId : payer.orgId,
    )
    .execute();
}

function boxesOf(
  rows: readonly { product: BillingProductId; quantity: number }[],
): ShedBoxes[] {
  const counts = new Map<BillingProductId, number>();
  for (const row of rows)
    if (product(row.product).kind === "shed")
      counts.set(row.product, (counts.get(row.product) ?? 0) + row.quantity);
  return [...counts].map(([id, quantity]) => ({ product: id, quantity }));
}

/** The orgs `userId` holds a seat with Team in, free ones only while Team is open to them. */
async function seatOrgs(db: Kysely<Tables>, userId: string): Promise<string[]> {
  const open = await mayUseTeam(db, userId);
  const rows = await db
    .selectFrom("orgs")
    .select("orgs.id")
    .where("orgs.id", "in", (eb) =>
      eb.selectFrom("org_users").select("org_id").where("user_id", "=", userId),
    )
    .where(open ? teamActive : teamPaid)
    .execute();
  return rows.map((row) => row.id);
}

/**
 * A person's or an org's plan and what it may use: Free's features for everyone, Team's through a
 * seat in a paid org, and the Shed boxes it bought. Until billing is live, everyone may use
 * everything; the plan still says what was bought.
 */
export async function allowance(
  db: Kysely<Tables>,
  payer: Payer,
  { live }: { live: boolean },
): Promise<Allowance> {
  const rows = await paidFor(db, payer);
  const orgs = "userId" in payer ? await seatOrgs(db, payer.userId) : [];
  const owns = (id: BillingProductId) => rows.some((row) => row.product === id);
  const plan: PlanId = owns("team") || orgs.length > 0 ? "team" : "free";
  return {
    plan,
    features: [...(live ? featuresOf(plan) : ALL_FEATURES)],
    boxes: boxesOf(rows),
    ...("userId" in payer ? { seatOrgs: orgs } : {}),
  };
}

/** The plan a person holds, for the account and its events. */
export async function planOf(
  db: Kysely<Tables>,
  userId: string,
): Promise<PlanId> {
  return (await allowance(db, { userId }, { live: true })).plan;
}
