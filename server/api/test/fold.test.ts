import { randomBytes } from "node:crypto";
import type { OrgRole } from "@sikemux/protocol";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { addressHash } from "../src/account/proofs.ts";
import { seatsHeld } from "../src/billing/seats.ts";
import type { Database } from "../src/db.ts";
import { backlog } from "../src/events/backlog.ts";
import { RateLimiter } from "../src/limits.ts";
import { inviteTokenHash } from "../src/orgs/shared.ts";
import {
  caller,
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
} from "./accounts.ts";
import { teamPlan } from "./billing.ts";
import { FakeClerk } from "./clerk.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const PERSONAL = "user_personal";
const WORK = "user_work";
const OTHER_OWNER = "user_other_owner";
const PROOF_KEY = Buffer.alloc(32, 7);

let database: Database;
let drop: () => Promise<void>;
let clerk: FakeClerk;
let app: ReturnType<typeof testApp>;
let call: ReturnType<typeof caller>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query(
    "truncate orgs, account_folds, address_proofs cascade",
  );
  clerk = new FakeClerk();
  app = testApp(database, new RateLimiter(), {
    clerk,
    addressProofKey: PROOF_KEY,
  });
  call = caller(app);
});

afterAll(() => drop());

function verified(userId: string) {
  return sessionToken(userId, { claims: { fva: [1, -1] } });
}

function setSignUp(userId: string, email: string) {
  const now = new Date();
  clerk.signUps.set(userId, {
    createdAt: now,
    email,
    addresses: [{ email, verified: true, addedAt: now }],
  });
}

async function admitUser(userId: string) {
  await database.db
    .insertInto("users")
    .values({ id: userId, admitted_at: new Date(Date.now() - 3_600_000) })
    .onConflict((oc) =>
      oc.column("id").doUpdateSet({
        admitted_at: new Date(Date.now() - 3_600_000),
      }),
    )
    .execute();
}

async function createOrgWithPlan(
  ownerId: string,
  name: string,
  seats: number,
): Promise<string> {
  await admitUser(ownerId);
  const { id: orgId } = await database.db
    .insertInto("orgs")
    .values({ name, created_by: ownerId })
    .returning("id")
    .executeTakeFirstOrThrow();
  await database.db
    .insertInto("org_users")
    .values({ org_id: orgId, user_id: ownerId, role: "owner" })
    .execute();
  if (seats > 0) await teamPlan(database.db, orgId, seats);
  return orgId;
}

async function createEmailInvite(
  orgId: string,
  invitedBy: string,
  email: string,
  role: OrgRole,
): Promise<{ id: string; token: string }> {
  const token = randomBytes(24).toString("base64url");
  const { id } = await database.db
    .insertInto("org_invites")
    .values({
      org_id: orgId,
      role,
      email: email.trim().toLowerCase(),
      token_hash: inviteTokenHash(token),
      invited_by: invitedBy,
      expires_at: new Date(Date.now() + 7 * 86_400_000),
    })
    .returning("id")
    .executeTakeFirstOrThrow();
  return { id, token };
}

async function startSeatFold(intoUser: string) {
  const response = await call("/v1/account/folds", await verified(intoUser), {
    method: "POST",
    json: { why: "seat" },
  });
  expect(response.status).toBe(201);
  return body(response, "FoldIntent");
}

describe("seat fold with pending email invites", () => {
  it("merges a pending email invite into an account that already owns the org", async () => {
    const orgId = await createOrgWithPlan(PERSONAL, "Northstar", 4);
    const workEmail = "owner@northstar.example";
    const invite = await createEmailInvite(orgId, PERSONAL, workEmail, "owner");
    setSignUp(WORK, workEmail);

    expect(await seatsHeld(database.db, orgId)).toBe(2);

    const intent = await startSeatFold(PERSONAL);

    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(200);
    const preview = await body(previewResponse, "FoldPreview");
    expect(preview.seats).toEqual(["Northstar"]);
    expect(preview.words).toContain("Northstar");
    expect(preview.words).not.toContain("made with the address above");

    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(204);

    expect(await seatsHeld(database.db, orgId)).toBe(1);

    const inviteRow = await database.db
      .selectFrom("org_invites")
      .select(["accepted_by", "accepted_at"])
      .where("id", "=", invite.id)
      .executeTakeFirstOrThrow();
    expect(inviteRow.accepted_by).toBe(PERSONAL);
    expect(inviteRow.accepted_at).not.toBeNull();

    const members = await database.db
      .selectFrom("org_users")
      .select(["user_id", "role"])
      .where("org_id", "=", orgId)
      .execute();
    expect(members).toEqual([{ user_id: PERSONAL, role: "owner" }]);

    const proof = await database.db
      .selectFrom("address_proofs")
      .select(["user_id", "domain", "org_id"])
      .where("address_hash", "=", addressHash(PROOF_KEY, workEmail))
      .executeTakeFirstOrThrow();
    expect(proof).toEqual({
      user_id: PERSONAL,
      domain: "northstar.example",
      org_id: orgId,
    });

    const deleted = await database.db
      .selectFrom("users")
      .select("deleted_at")
      .where("id", "=", WORK)
      .executeTakeFirstOrThrow();
    expect(deleted.deleted_at).not.toBeNull();
    expect(clerk.deleted).toContain(WORK);
  });

  it("claims a pending email invite into a new org membership", async () => {
    const orgId = await createOrgWithPlan(OTHER_OWNER, "Acme", 2);
    await admitUser(PERSONAL);
    const workEmail = "member@acme.example";
    const invite = await createEmailInvite(
      orgId,
      OTHER_OWNER,
      workEmail,
      "admin",
    );
    setSignUp(WORK, workEmail);

    expect(await seatsHeld(database.db, orgId)).toBe(2);

    const intent = await startSeatFold(PERSONAL);

    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(200);
    const preview = await body(previewResponse, "FoldPreview");
    expect(preview.seats).toEqual(["Acme"]);

    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(204);

    expect(await seatsHeld(database.db, orgId)).toBe(2);

    const membership = await database.db
      .selectFrom("org_users")
      .select(["user_id", "role", "invited_by"])
      .where("org_id", "=", orgId)
      .where("user_id", "=", PERSONAL)
      .executeTakeFirstOrThrow();
    expect(membership).toEqual({
      user_id: PERSONAL,
      role: "admin",
      invited_by: OTHER_OWNER,
    });

    const inviteRow = await database.db
      .selectFrom("org_invites")
      .select("accepted_by")
      .where("id", "=", invite.id)
      .executeTakeFirstOrThrow();
    expect(inviteRow.accepted_by).toBe(PERSONAL);

    const ownerEvents = await backlog(database.db, {
      userId: OTHER_OWNER,
      role: "host",
      key: null,
      after: 0,
      limit: 50,
    });
    expect(ownerEvents).toContainEqual(
      expect.objectContaining({ type: "orgs.changed" }),
    );
  });

  it("refuses seat fold preview when the account holds no seats or invites", async () => {
    await admitUser(PERSONAL);
    setSignUp(WORK, "nobody@empty.example");

    const intent = await startSeatFold(PERSONAL);

    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(409);
    const { error } = await body(previewResponse, "ApiError");
    expect(error.message).toContain("holds no org seats");
  });

  it("refuses claiming a pending invite when the org has no live Team plan", async () => {
    const orgId = await createOrgWithPlan(OTHER_OWNER, "Lapsed", 0);
    await admitUser(PERSONAL);
    const workEmail = "member@lapsed.example";
    const invite = await createEmailInvite(
      orgId,
      OTHER_OWNER,
      workEmail,
      "user",
    );
    setSignUp(WORK, workEmail);

    const intent = await startSeatFold(PERSONAL);

    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(409);
    const previewError = await body(previewResponse, "ApiError");
    expect(previewError.error.message).toContain("no free seat");

    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(409);

    const inviteRow = await database.db
      .selectFrom("org_invites")
      .select("accepted_at")
      .where("id", "=", invite.id)
      .executeTakeFirstOrThrow();
    expect(inviteRow.accepted_at).toBeNull();
  });

  it("does not consume a pending email invite during an invite-triggered fold", async () => {
    const orgId = await createOrgWithPlan(OTHER_OWNER, "Beta", 2);
    await admitUser(PERSONAL);
    const workEmail = "invitee@beta.example";
    const invite = await createEmailInvite(
      orgId,
      OTHER_OWNER,
      workEmail,
      "user",
    );
    setSignUp(WORK, workEmail);

    const startResponse = await call(
      "/v1/account/folds",
      await verified(WORK),
      {
        method: "POST",
        json: { why: "invite", inviteToken: invite.token },
      },
    );
    expect(startResponse.status).toBe(201);
    const intent = await body(startResponse, "FoldIntent");

    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(PERSONAL),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(204);

    const inviteRow = await database.db
      .selectFrom("org_invites")
      .select("accepted_at")
      .where("id", "=", invite.id)
      .executeTakeFirstOrThrow();
    expect(inviteRow.accepted_at).toBeNull();
  });

  it("marks host-started seat folds as fromApp and notifies the host with the fold id", async () => {
    const orgId = await createOrgWithPlan(PERSONAL, "Northstar", 4);
    const workEmail = "owner@northstar.example";
    await createEmailInvite(orgId, PERSONAL, workEmail, "owner");
    setSignUp(WORK, workEmail);

    const host = await registered(app, PERSONAL, "host");
    const startBody = JSON.stringify({ why: "seat" });
    const startResponse = await app.request("/v1/account/folds", {
      method: "POST",
      headers: {
        authorization: hostAuthorization(
          host,
          "POST",
          "/v1/account/folds",
          startBody,
        ),
        "content-type": "application/json",
      },
      body: startBody,
    });
    expect(startResponse.status).toBe(201);
    const intent = await body(startResponse, "FoldIntent");

    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(200);
    const preview = await body(previewResponse, "FoldPreview");
    expect(preview.fromApp).toBe(true);
    expect(preview.doneTitle).toBe("Seat brought over");
    expect(preview.doneWords).toContain("Return to Sikemux");
    expect(preview.doneWords.toLowerCase()).not.toContain("deleted");
    expect(preview.words.toLowerCase()).not.toContain("deleted");

    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(204);

    const hostEvents = await backlog(database.db, {
      userId: PERSONAL,
      role: "host",
      key: host.key,
      after: 0,
      limit: 50,
    });
    expect(hostEvents).toContainEqual(
      expect.objectContaining({
        type: "orgs.changed",
        foldId: intent.id,
      }),
    );
  });

  it("leaves fromApp unset for web-started seat folds", async () => {
    const orgId = await createOrgWithPlan(PERSONAL, "Northstar", 4);
    const workEmail = "owner@northstar.example";
    await createEmailInvite(orgId, PERSONAL, workEmail, "owner");
    setSignUp(WORK, workEmail);

    const intent = await startSeatFold(PERSONAL);
    const previewResponse = await call(
      `/v1/account/folds/${intent.id}/preview`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(previewResponse.status).toBe(200);
    const preview = await body(previewResponse, "FoldPreview");
    expect(preview.fromApp).toBeUndefined();
    expect(preview.doneWords).not.toContain("sign in with either address");
    expect(preview.doneWords.toLowerCase()).not.toContain("deleted");
  });

  it("records seat_email on org_users without attaching the work email onto the personal Clerk account", async () => {
    await admitUser(PERSONAL);
    const orgId = await createOrgWithPlan(OTHER_OWNER, "Northstar", 4);
    const workEmail = "founder@northstar.example";
    await createEmailInvite(orgId, OTHER_OWNER, workEmail, "user");
    setSignUp(PERSONAL, "kishore@personal.example");
    setSignUp(WORK, workEmail);

    const intent = await startSeatFold(PERSONAL);
    const confirmResponse = await call(
      `/v1/account/folds/${intent.id}/confirm`,
      await verified(WORK),
      { method: "POST", json: { secret: intent.secret } },
    );
    expect(confirmResponse.status).toBe(204);
    expect(clerk.deleted).toContain(WORK);
    const membership = await database.db
      .selectFrom("org_users")
      .select("seat_email")
      .where("org_id", "=", orgId)
      .where("user_id", "=", PERSONAL)
      .executeTakeFirstOrThrow();
    expect(membership.seat_email).toBe(workEmail);
    expect(
      clerk.signUps
        .get(PERSONAL)
        ?.addresses.some((entry) => entry.email === workEmail),
    ).toBe(false);
  });
});
