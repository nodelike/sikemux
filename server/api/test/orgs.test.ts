import type { OrgRole } from "@sikemux/protocol";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { clerkBackend } from "../src/account/clerk.ts";
import type { Database } from "../src/db.ts";
import { resendInviteMailer, type InviteEmail } from "../src/orgs/mail.ts";
import {
  caller,
  emptyTables,
  events,
  hostAuthorization,
  migratedDatabase,
  registered,
} from "./accounts.ts";
import { teamPlan } from "./billing.ts";
import { FakeClerk } from "./clerk.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let call: ReturnType<typeof caller>;

const OWNER = "user_owner";
const ADMIN = "user_admin";
const MEMBER = "user_member";
const NEWCOMER = "user_newcomer";

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query("truncate orgs cascade");
  await database.pool.query(
    "insert into users (id, staff) select unnest($1::text[]), true",
    [[OWNER, ADMIN, MEMBER, NEWCOMER]],
  );
  app = testApp(database, undefined, { clerk: new FakeClerk() });
  call = caller(app);
});

afterAll(() => drop());

async function as(
  userId: string,
  path: string,
  init: { method?: string; json?: unknown } = {},
) {
  return call(path, await sessionToken(userId), init);
}

async function createOrg(seats: number) {
  const response = await as(OWNER, "/v1/orgs", {
    method: "POST",
    json: { name: "Acme" },
  });
  expect(response.status).toBe(201);
  const org = await body(response, "Org");
  if (seats > 0) await teamPlan(database.db, org.id, seats);
  return org.id;
}

async function invite(by: string, orgId: string, role: OrgRole) {
  return as(by, `/v1/orgs/${orgId}/invites`, {
    method: "POST",
    json: { role },
  });
}

async function join(userId: string, token: string) {
  return as(userId, "/v1/orgs/join", { method: "POST", json: { token } });
}

async function addMember(orgId: string, userId: string, role: OrgRole) {
  const response = await invite(OWNER, orgId, role);
  expect(response.status).toBe(201);
  const { token } = await body(response, "OrgInviteCreated");
  expect((await join(userId, token)).status).toBe(200);
}

/** An org with an owner, an admin and a user, and seats to spare. */
async function fullOrg() {
  const orgId = await createOrg(10);
  await addMember(orgId, ADMIN, "admin");
  await addMember(orgId, MEMBER, "user");
  return orgId;
}

async function memberId(orgId: string, userId: string) {
  const { id } = await database.db
    .selectFrom("org_users")
    .select("id")
    .where("org_id", "=", orgId)
    .where("user_id", "=", userId)
    .executeTakeFirstOrThrow();
  return id;
}

async function setRole(
  by: string,
  orgId: string,
  userId: string,
  role: OrgRole,
) {
  return as(
    by,
    `/v1/orgs/${orgId}/members/${await memberId(orgId, userId)}/role`,
    { method: "PUT", json: { role } },
  );
}

async function remove(by: string, orgId: string, userId: string) {
  return as(by, `/v1/orgs/${orgId}/members/${await memberId(orgId, userId)}`, {
    method: "DELETE",
  });
}

describe("orgs", () => {
  it("answer only staff accounts", async () => {
    await database.pool.query("update users set staff = false where id = $1", [
      NEWCOMER,
    ]);
    expect((await as(NEWCOMER, "/v1/orgs")).status).toBe(404);
    expect(
      (
        await as(NEWCOMER, "/v1/orgs", {
          method: "POST",
          json: { name: "Acme" },
        })
      ).status,
    ).toBe(404);
  });

  it("let a user only look", async () => {
    const orgId = await fullOrg();
    expect((await as(MEMBER, `/v1/orgs/${orgId}/members`)).status).toBe(200);
    expect(
      (
        await as(MEMBER, `/v1/orgs/${orgId}/name`, {
          method: "POST",
          json: { name: "Mine" },
        })
      ).status,
    ).toBe(403);
    expect((await invite(MEMBER, orgId, "user")).status).toBe(403);
    expect((await as(MEMBER, `/v1/orgs/${orgId}/invites`)).status).toBe(403);
    expect((await setRole(MEMBER, orgId, MEMBER, "admin")).status).toBe(403);
    expect((await remove(MEMBER, orgId, ADMIN)).status).toBe(403);
    expect(
      (await as(MEMBER, `/v1/orgs/${orgId}`, { method: "DELETE" })).status,
    ).toBe(403);
  });

  it("let an admin manage admins and users but not owners", async () => {
    const orgId = await fullOrg();
    expect(
      (
        await as(ADMIN, `/v1/orgs/${orgId}/name`, {
          method: "POST",
          json: { name: "Acme Two" },
        })
      ).status,
    ).toBe(200);
    expect((await invite(ADMIN, orgId, "admin")).status).toBe(201);
    expect((await invite(ADMIN, orgId, "owner")).status).toBe(403);
    expect((await setRole(ADMIN, orgId, MEMBER, "owner")).status).toBe(403);
    expect((await setRole(ADMIN, orgId, OWNER, "user")).status).toBe(403);
    expect((await remove(ADMIN, orgId, OWNER)).status).toBe(403);
    expect((await setRole(ADMIN, orgId, MEMBER, "admin")).status).toBe(200);
    expect((await remove(ADMIN, orgId, MEMBER)).status).toBe(204);
    expect(
      (await as(ADMIN, `/v1/orgs/${orgId}`, { method: "DELETE" })).status,
    ).toBe(403);
  });

  it("keep the last owner", async () => {
    const orgId = await fullOrg();
    expect(
      (await as(OWNER, `/v1/orgs/${orgId}/leave`, { method: "POST" })).status,
    ).toBe(409);
    expect((await setRole(OWNER, orgId, OWNER, "admin")).status).toBe(409);
    expect((await remove(OWNER, orgId, OWNER)).status).toBe(409);

    expect((await setRole(OWNER, orgId, ADMIN, "owner")).status).toBe(200);
    expect(
      (await as(OWNER, `/v1/orgs/${orgId}/leave`, { method: "POST" })).status,
    ).toBe(204);
    expect((await setRole(ADMIN, orgId, ADMIN, "user")).status).toBe(409);
  });

  it("tell a person's apps their plan changed when their seat starts or ends", async () => {
    const orgId = await createOrg(10);
    const planChanges = async () =>
      (await events(database))
        .filter((event) => event.type === "plan.changed")
        .map((event) => event.user_id);

    await addMember(orgId, ADMIN, "admin");
    await addMember(orgId, MEMBER, "user");
    expect(await planChanges()).toEqual([ADMIN, MEMBER]);

    expect((await setRole(OWNER, orgId, MEMBER, "admin")).status).toBe(200);
    expect(await planChanges()).toEqual([ADMIN, MEMBER]);

    expect((await remove(OWNER, orgId, MEMBER)).status).toBe(204);
    expect(
      (await as(ADMIN, `/v1/orgs/${orgId}/leave`, { method: "POST" })).status,
    ).toBe(204);
    expect(await planChanges()).toEqual([ADMIN, MEMBER, MEMBER, ADMIN]);
  });

  it("tell existing org members when someone joins so their hosts refresh team presence", async () => {
    const orgId = await createOrg(10);
    await addMember(orgId, ADMIN, "admin");
    const before = (await events(database)).length;

    await addMember(orgId, MEMBER, "user");
    const after = (await events(database))
      .slice(before)
      .filter((event) => event.type === "orgs.changed")
      .map((event) => event.user_id)
      .sort();
    expect(after).toEqual([ADMIN, MEMBER, OWNER]);
  });

  it("refuse deleting the account of an org's only owner while others are in it", async () => {
    await fullOrg();
    const token = await sessionToken(OWNER, { claims: { fva: [0, -1] } });
    const response = await call("/v1/account", token, { method: "DELETE" });
    expect(response.status).toBe(409);
  });

  it("give hosts an org's logo id and let them read, not change, its logo", async () => {
    const orgId = await fullOrg();
    const png = Buffer.from([
      0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d,
    ]);
    const uploaded = await app.request(`/v1/orgs/${orgId}/logo`, {
      method: "PUT",
      headers: {
        authorization: `Bearer ${await sessionToken(OWNER)}`,
        "content-type": "image/png",
      },
      body: png,
    });
    expect(uploaded.status).toBe(200);
    const org = await body(uploaded, "Org");
    expect(org.logo).toBeTruthy();

    const memberHost = await registered(app, MEMBER, "host");
    const memberships = await app.request("/v1/account/orgs", {
      headers: {
        authorization: hostAuthorization(memberHost, "GET", "/v1/account/orgs"),
      },
    });
    expect(memberships.status).toBe(200);
    const listed = await body(memberships, "OrgMemberships");
    expect(listed.orgs[0]?.logo).toBe(org.logo);

    const logoPath = `/v1/orgs/${orgId}/logo`;
    const fetched = await app.request(logoPath, {
      headers: {
        authorization: hostAuthorization(memberHost, "GET", logoPath),
      },
    });
    expect(fetched.status).toBe(200);
    expect(fetched.headers.get("content-type")).toBe("image/png");
    expect(Buffer.from(await fetched.arrayBuffer())).toEqual(png);

    const ownerHost = await registered(app, OWNER, "host");
    const putAsHost = await app.request(logoPath, {
      method: "PUT",
      headers: {
        authorization: hostAuthorization(ownerHost, "PUT", logoPath),
        "content-type": "image/png",
      },
    });
    expect(putAsHost.status).toBe(403);
    const deleteAsHost = await app.request(logoPath, {
      method: "DELETE",
      headers: {
        authorization: hostAuthorization(ownerHost, "DELETE", logoPath),
      },
    });
    expect(deleteAsHost.status).toBe(403);
  });
});

describe("invites", () => {
  it("work once", async () => {
    const orgId = await createOrg(3);
    const { token } = await body(
      await invite(OWNER, orgId, "user"),
      "OrgInviteCreated",
    );
    const joined = await join(MEMBER, token);
    expect(joined.status).toBe(200);
    expect((await body(joined, "Org")).role).toBe("user");
    expect((await join(NEWCOMER, token)).status).toBe(404);
  });

  it("expire", async () => {
    const orgId = await createOrg(3);
    const { token } = await body(
      await invite(OWNER, orgId, "user"),
      "OrgInviteCreated",
    );
    await database.pool.query(
      "update org_invites set expires_at = now() - interval '1 second'",
    );
    expect((await join(MEMBER, token)).status).toBe(404);
  });

  it("name their org to a reader with no session only while they would join", async () => {
    const preview = async (token: string) => {
      const response = await app.request("/v1/orgs/join/preview", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ token }),
      });
      expect(response.status).toBe(200);
      return (await body(response, "OrgInvitePreview")).orgName;
    };
    const orgId = await createOrg(5);
    const created = async () =>
      (await body(await invite(OWNER, orgId, "user"), "OrgInviteCreated"))
        .token;
    const live = await created();
    expect(await preview(live)).toBe("Acme");

    const used = await created();
    expect((await join(MEMBER, used)).status).toBe(200);
    const expired = await created();
    await database.pool.query(
      "update org_invites set expires_at = now() - interval '1 second' where token_hash = encode(sha256($1::bytea), 'hex')",
      [expired],
    );
    const revoked = await created();
    await database.pool.query(
      "update org_invites set revoked_at = now() where token_hash = encode(sha256($1::bytea), 'hex')",
      [revoked],
    );
    for (const token of [used, expired, revoked, "A".repeat(43)])
      expect(await preview(token)).toBeNull();
    expect(await preview(live)).toBe("Acme");
  });

  it("stop at the seat limit, with each pending invite holding a seat", async () => {
    const orgId = await createOrg(3);
    expect((await invite(OWNER, orgId, "user")).status).toBe(201);
    const second = await body(
      await invite(OWNER, orgId, "user"),
      "OrgInviteCreated",
    );
    expect((await invite(OWNER, orgId, "user")).status).toBe(409);

    const revoked = await as(
      OWNER,
      `/v1/orgs/${orgId}/invites/${second.invite.id}`,
      { method: "DELETE" },
    );
    expect(revoked.status).toBe(204);
    expect((await join(MEMBER, second.token)).status).toBe(404);
    expect((await invite(OWNER, orgId, "user")).status).toBe(201);
  });

  it("are refused while the org has no Team plan", async () => {
    const orgId = await createOrg(0);
    await database.db
      .updateTable("orgs")
      .set({ preview_seats: null })
      .where("id", "=", orgId)
      .execute();
    expect((await invite(OWNER, orgId, "user")).status).toBe(409);
  });

  it("return 503 when email invites are requested without Resend configured", async () => {
    const orgId = await createOrg(3);
    const response = await as(OWNER, `/v1/orgs/${orgId}/invites`, {
      method: "POST",
      json: { role: "user", email: "teammate@example.com" },
    });
    expect(response.status).toBe(503);
    expect((await body(response, "ApiError")).error.message).toBe(
      "Email invites are not configured",
    );
  });

  it("validate, normalize, send, list, and resend email invites via Resend", async () => {
    const sent: InviteEmail[] = [];
    const resendBodies: Array<{
      from: string;
      to: string[];
      subject: string;
      html: string;
      text: string;
    }> = [];
    const inviteMail = resendInviteMailer(
      { apiKey: "re_test_key", from: "Sikemux <invites@sikemux.com>" },
      async (url, init) => {
        expect(url).toBe("https://api.resend.com/emails");
        expect(
          (init?.headers as Record<string, string> | undefined)?.authorization,
        ).toBe("Bearer re_test_key");
        resendBodies.push(JSON.parse(String(init?.body)));
        return Response.json({ id: "email_1" });
      },
    );
    app = testApp(database, undefined, {
      clerk: new FakeClerk(),
      inviteMail: {
        async sendInvite(invite, log) {
          sent.push(invite);
          await inviteMail.sendInvite(invite, log);
        },
      },
    });
    call = caller(app);

    const orgId = await createOrg(4);
    expect(
      (
        await as(OWNER, `/v1/orgs/${orgId}/invites`, {
          method: "POST",
          json: { role: "user", email: "not-an-email" },
        })
      ).status,
    ).toBe(400);

    const createdRes = await as(OWNER, `/v1/orgs/${orgId}/invites`, {
      method: "POST",
      json: { role: "admin", email: "  Grace@Example.COM " },
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "OrgInviteCreated");
    expect(created.invite.email).toBe("grace@example.com");
    expect(created.invite.sentAt).toBeDefined();
    expect(sent).toHaveLength(1);
    expect(sent[0]?.to).toBe("grace@example.com");
    expect(resendBodies[0]?.from).toBe("Sikemux <invites@sikemux.com>");
    expect(resendBodies[0]?.html).toContain(created.link);
    expect(resendBodies[0]?.text).toContain(created.link);
    expect(resendBodies[0]?.text).toContain("Admin");

    expect(
      (
        await as(OWNER, `/v1/orgs/${orgId}/invites`, {
          method: "POST",
          json: { role: "user", email: "grace@example.com" },
        })
      ).status,
    ).toBe(409);

    const listed = await body(
      await as(OWNER, `/v1/orgs/${orgId}/invites`),
      "OrgInviteList",
    );
    expect(listed.invites).toHaveLength(1);
    expect(listed.invites[0]?.email).toBe("grace@example.com");
    expect(listed.invites[0]?.sentAt).toBeDefined();

    const resentRes = await as(
      OWNER,
      `/v1/orgs/${orgId}/invites/${created.invite.id}/resend`,
      { method: "POST" },
    );
    expect(resentRes.status).toBe(200);
    const resent = await body(resentRes, "OrgInviteCreated");
    expect(resent.token).not.toBe(created.token);
    expect(sent).toHaveLength(2);
    expect((await join(MEMBER, created.token)).status).toBe(404);
    expect((await join(MEMBER, resent.token)).status).toBe(200);

    const linkOnly = await body(
      await invite(OWNER, orgId, "user"),
      "OrgInviteCreated",
    );
    expect(linkOnly.invite.email).toBeUndefined();
    expect(
      (
        await as(
          OWNER,
          `/v1/orgs/${orgId}/invites/${linkOnly.invite.id}/resend`,
          {
            method: "POST",
          },
        )
      ).status,
    ).toBe(400);
  });

  it("rolls back the invite when Resend fails on create or resend", async () => {
    let fail = true;
    const inviteMail = resendInviteMailer(
      { apiKey: "re_test_key", from: "Sikemux <invites@sikemux.com>" },
      async () =>
        fail
          ? Response.json({ name: "application_error" }, { status: 500 })
          : Response.json({ id: "email_ok" }),
    );
    app = testApp(database, undefined, {
      clerk: new FakeClerk(),
      inviteMail,
    });
    call = caller(app);

    const orgId = await createOrg(2);
    const failedCreate = await as(OWNER, `/v1/orgs/${orgId}/invites`, {
      method: "POST",
      json: { role: "user", email: "alex@example.com" },
    });
    expect(failedCreate.status).toBe(503);
    const afterFailedCreate = await body(
      await as(OWNER, `/v1/orgs/${orgId}/invites`),
      "OrgInviteList",
    );
    expect(afterFailedCreate.invites).toHaveLength(0);

    fail = false;
    const created = await body(
      await as(OWNER, `/v1/orgs/${orgId}/invites`, {
        method: "POST",
        json: { role: "user", email: "alex@example.com" },
      }),
      "OrgInviteCreated",
    );
    fail = true;
    expect(
      (
        await as(
          OWNER,
          `/v1/orgs/${orgId}/invites/${created.invite.id}/resend`,
          { method: "POST" },
        )
      ).status,
    ).toBe(503);
    expect((await join(MEMBER, created.token)).status).toBe(200);
  });
});

describe("joining by domain", () => {
  it("gives a Clerk test address no standing at its domain", async () => {
    const orgId = await createOrg(10);
    await database.pool.query(
      `insert into org_domains (org_id, domain, token, added_by, verified_at, ours_since)
       values ($1, 'acme.example', 'abcdefghijklmnopqrstuv', $2, now(), now())`,
      [orgId, OWNER],
    );
    let addresses: string[] = [];
    const clerk = clerkBackend("sk_test_abc", async () =>
      Response.json({
        id: NEWCOMER,
        email_addresses: addresses.map((email_address, index) => ({
          id: `idn_${index}`,
          email_address,
          verification: { status: "verified" },
        })),
      }),
    );
    call = caller(testApp(database, undefined, { clerk }));
    const offered = async () =>
      (await body(await as(NEWCOMER, "/v1/orgs/offers"), "OrgOfferList"))
        .offers;

    for (const address of [
      "maya+clerk_test@acme.example",
      "maya+CLERK_TEST@ACME.example",
      "maya+clerk_test_2@acme.example",
      "maya+foo+clerk_test@acme.example",
    ]) {
      addresses = [address];
      expect(await offered()).toEqual([]);
      const joined = await as(NEWCOMER, "/v1/orgs/offers/join", {
        method: "POST",
        json: { orgId },
      });
      expect(joined.status).toBe(404);
    }

    addresses = ["maya@acme.example"];
    expect((await offered()).map((offer) => offer.orgId)).toEqual([orgId]);
  });
});
