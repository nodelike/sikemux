import { createHmac, randomBytes } from "node:crypto";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import { sweepClerk } from "../src/account/clerk-sweeper.ts";
import { addressHash } from "../src/account/proofs.ts";
import type { Database } from "../src/db.ts";
import { RateLimiter } from "../src/limits.ts";
import { caller, emptyTables, migratedDatabase } from "./accounts.ts";
import { FakeClerk } from "./clerk.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const OWNER = "user_owner";
const MAYA = "user_maya";
const PROOF_KEY = Buffer.alloc(32, 7);
const WEBHOOK_SECRET = randomBytes(24);

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query("truncate orgs, host_sign_ins cascade");
});

afterAll(() => drop());

async function seedOrgWithMember({
  withVerifiedDomain = true,
  withProof = false,
  mayaRole = "user",
  includeOwner = true,
}: {
  withVerifiedDomain?: boolean;
  withProof?: boolean;
  mayaRole?: "owner" | "user";
  includeOwner?: boolean;
} = {}) {
  const hourAgo = new Date(Date.now() - 3_600_000);
  await database.db
    .insertInto("users")
    .values([
      { id: OWNER, admitted_at: hourAgo },
      { id: MAYA, admitted_at: hourAgo },
    ])
    .execute();
  const { id: orgId } = await database.db
    .insertInto("orgs")
    .values({ name: "Acme", created_by: OWNER })
    .returning("id")
    .executeTakeFirstOrThrow();
  if (includeOwner) {
    await database.db
      .insertInto("org_users")
      .values({ org_id: orgId, user_id: OWNER, role: "owner" })
      .execute();
  }
  const { id: mayaMemberId } = await database.db
    .insertInto("org_users")
    .values({ org_id: orgId, user_id: MAYA, role: mayaRole })
    .returning("id")
    .executeTakeFirstOrThrow();
  if (withVerifiedDomain) {
    await database.db
      .insertInto("org_domains")
      .values({
        org_id: orgId,
        domain: "acme.example",
        token: "a".repeat(22),
        added_by: OWNER,
        joining: "offered",
        verified_at: hourAgo,
        ours_since: hourAgo,
      })
      .execute();
  }
  if (withProof) {
    await database.db
      .insertInto("address_proofs")
      .values({
        address_hash: addressHash(PROOF_KEY, "maya@acme.example"),
        user_id: MAYA,
        domain: "acme.example",
        org_id: orgId,
        via: "fold",
      })
      .execute();
  }

  const clerk = new FakeClerk();
  clerk.users.set(MAYA, {
    primaryAddressId: "idn_own",
    addresses: [
      {
        id: "idn_own",
        email: "maya@okafor.example",
        signsIn: true,
        verified: true,
        addedAt: hourAgo,
      },
      {
        id: "idn_work",
        email: "maya@acme.example",
        signsIn: true,
        verified: true,
        addedAt: new Date(),
      },
    ],
    externalAccounts: [
      {
        id: "eac_work",
        provider: "google",
        email: "maya@acme.example",
        addedAt: new Date(),
      },
    ],
    phones: [],
    wallets: [],
    undated: [],
    accountsWithoutId: [],
    passwordSetAt: hourAgo,
  });

  const app = testApp(database, new RateLimiter(), {
    clerk,
    addressProofKey: PROOF_KEY,
    webhookSecret: `whsec_${WEBHOOK_SECRET.toString("base64")}`,
  });

  return { orgId, mayaMemberId, clerk, app, call: caller(app) };
}

function webhookHeaders(payload: string) {
  const id = `msg_${randomBytes(6).toString("hex")}`;
  const timestamp = String(Math.floor(Date.now() / 1000));
  const signature = createHmac("sha256", WEBHOOK_SECRET)
    .update(`${id}.${timestamp}.${payload}`)
    .digest("base64");
  return {
    "content-type": "application/json",
    "svix-id": id,
    "svix-timestamp": timestamp,
    "svix-signature": `v1,${signature}`,
  };
}

it("allows adding a work email as a sign-in and keeps it across tidy and user.updated", async () => {
  const { clerk, app, call } = await seedOrgWithMember({ withProof: true });
  const token = await sessionToken(MAYA);

  const check = await call("/v1/account/sign-ins/check", token, {
    method: "POST",
    json: { email: "maya@acme.example" },
  });
  expect(check.status).toBe(204);

  const tidy = await call("/v1/account/sign-ins/tidy", token, {
    method: "POST",
  });
  expect(tidy.status).toBe(200);
  expect(await body(tidy, "SignInsTidied")).toEqual({ removed: [] });

  const payload = JSON.stringify({
    type: "user.updated",
    data: {
      id: MAYA,
      primary_email_address_id: "idn_own",
      email_addresses: [
        {
          id: "idn_own",
          email_address: "maya@okafor.example",
          verification: { status: "verified" },
        },
        {
          id: "idn_work",
          email_address: "maya@acme.example",
          verification: { status: "verified" },
        },
      ],
    },
  });
  const webhook = await app.request("/v1/webhooks/clerk", {
    method: "POST",
    headers: webhookHeaders(payload),
    body: payload,
  });
  expect(webhook.status).toBe(204);

  expect(clerk.users.get(MAYA)?.addresses.map((a) => a.id)).toEqual([
    "idn_own",
    "idn_work",
  ]);
  expect(clerk.users.get(MAYA)?.externalAccounts.map((a) => a.id)).toEqual([
    "eac_work",
  ]);
});

it("removes org work email and OAuth from Clerk when a member leaves, and tells them once via tidy", async () => {
  const { orgId, clerk, call } = await seedOrgWithMember();

  const leave = await call(
    `/v1/orgs/${orgId}/leave`,
    await sessionToken(MAYA),
    {
      method: "POST",
    },
  );
  expect(leave.status).toBe(204);

  expect(clerk.users.get(MAYA)?.addresses.map((a) => a.id)).toEqual([
    "idn_own",
  ]);
  expect(clerk.users.get(MAYA)?.externalAccounts).toEqual([]);

  const firstTidy = await call(
    "/v1/account/sign-ins/tidy",
    await sessionToken(MAYA),
    { method: "POST" },
  );
  expect(firstTidy.status).toBe(200);
  expect(await body(firstTidy, "SignInsTidied")).toEqual({
    removed: [
      expect.objectContaining({
        domain: "acme.example",
        orgName: "Acme",
        provider: "google",
      }),
    ],
  });

  const secondTidy = await call(
    "/v1/account/sign-ins/tidy",
    await sessionToken(MAYA),
    { method: "POST" },
  );
  expect(await body(secondTidy, "SignInsTidied")).toEqual({ removed: [] });

  const auditRow = await database.db
    .selectFrom("audit")
    .select(["action", "subject", "detail"])
    .where("user_id", "=", MAYA)
    .where("action", "=", "account.work_sign_in_removed")
    .executeTakeFirst();
  expect(auditRow).toEqual({
    action: "account.work_sign_in_removed",
    subject: orgId,
    detail: { domain: "acme.example", provider: "google" },
  });
});

it("removes a fold-proven work email when an admin removes a member, even without a verified org domain", async () => {
  const { orgId, mayaMemberId, clerk, call } = await seedOrgWithMember({
    withVerifiedDomain: false,
    withProof: true,
  });

  const remove = await call(
    `/v1/orgs/${orgId}/members/${mayaMemberId}`,
    await sessionToken(OWNER),
    { method: "DELETE" },
  );
  expect(remove.status).toBe(204);

  expect(clerk.users.get(MAYA)?.addresses.map((a) => a.id)).toEqual([
    "idn_own",
  ]);
  expect(clerk.users.get(MAYA)?.externalAccounts).toEqual([]);
});

it("promotes another verified email to primary before removing the org work email on org delete", async () => {
  const { orgId, clerk, call } = await seedOrgWithMember({
    mayaRole: "owner",
    includeOwner: false,
  });
  const maya = clerk.users.get(MAYA);
  if (!maya) throw new Error("no Maya");
  maya.primaryAddressId = "idn_work";

  const del = await call(`/v1/orgs/${orgId}`, await sessionToken(MAYA), {
    method: "DELETE",
  });
  expect(del.status).toBe(204);

  expect(clerk.users.get(MAYA)?.primaryAddressId).toBe("idn_own");
  expect(clerk.users.get(MAYA)?.addresses.map((a) => a.id)).toEqual([
    "idn_own",
  ]);
  expect(clerk.users.get(MAYA)?.externalAccounts).toEqual([]);
});

it("never locks a user out when the org work email is their only sign-in", async () => {
  const { orgId, clerk, call } = await seedOrgWithMember();
  const maya = clerk.users.get(MAYA);
  if (!maya) throw new Error("no Maya");
  maya.addresses = maya.addresses.filter((a) => a.id === "idn_work");
  maya.primaryAddressId = "idn_work";

  const leave = await call(
    `/v1/orgs/${orgId}/leave`,
    await sessionToken(MAYA),
    {
      method: "POST",
    },
  );
  expect(leave.status).toBe(204);

  expect(clerk.users.get(MAYA)?.addresses.map((a) => a.id)).toEqual([
    "idn_work",
  ]);
  expect(clerk.users.get(MAYA)?.externalAccounts.map((a) => a.id)).toEqual([
    "eac_work",
  ]);
});

it("revokes pending ended_sessions in Clerk on sweepClerk", async () => {
  const clerk = new FakeClerk();
  await database.db
    .insertInto("users")
    .values({ id: MAYA, admitted_at: new Date() })
    .execute();
  await database.db
    .insertInto("ended_sessions")
    .values({
      session_id: "sess_due",
      user_id: MAYA,
      made_at: new Date(Date.now() - 10_000),
      ended_at: null,
      clerk_retry_at: new Date(Date.now() - 1_000),
    })
    .execute();

  await sweepClerk(database.db, clerk, null, log);

  expect(clerk.revoked).toEqual(["sess_due"]);
  const row = await database.db
    .selectFrom("ended_sessions")
    .select("ended_at")
    .where("session_id", "=", "sess_due")
    .executeTakeFirstOrThrow();
  expect(row.ended_at).not.toBeNull();
});
