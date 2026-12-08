import { createPrivateKey, verify, createPublicKey } from "node:crypto";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { peerMessage, signPeerTicket } from "../src/join/signer.ts";
import vector from "../../protocol/vectors/peer.json" with { type: "json" };
import join from "../../protocol/vectors/join.json" with { type: "json" };
import {
  caller,
  emptyTables,
  events,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import { teamPlan } from "./billing.ts";
import { FakeClerk } from "./clerk.ts";
import { clientPeer, hostPeer, runApi, webPeer } from "./live.ts";
import { body, joinSigner, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ARJUN = "user_arjun";
const MEI = "user_mei";
const OUTSIDER = "user_outsider";
const PROJECT = "ab".repeat(32);

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query("truncate orgs cascade");
  await database.pool.query(
    "insert into users (id, staff) select unnest($1::text[]), true",
    [[ARJUN, MEI, OUTSIDER]],
  );
  app = testApp(database, undefined, { clerk: new FakeClerk() });
});

afterAll(() => drop());

function signed(
  host: TestDevice,
  path: string,
  method = "GET",
  json?: unknown,
) {
  const text = json === undefined ? "" : JSON.stringify(json);
  return app.request(path, {
    method,
    headers: {
      authorization: hostAuthorization(host, method, path, text),
      "content-type": "application/json",
    },
    ...(json === undefined ? {} : { body: text }),
  });
}

async function org(paid: boolean) {
  const { id } = await database.db
    .insertInto("orgs")
    .values({ name: "Acme", created_by: ARJUN })
    .returning("id")
    .executeTakeFirstOrThrow();
  await database.db
    .insertInto("org_users")
    .values([
      { org_id: id, user_id: ARJUN, role: "owner" },
      { org_id: id, user_id: MEI, role: "user" },
    ])
    .execute();
  if (paid) await teamPlan(database.db, id, 5);
  return id;
}

const share = (host: TestDevice, orgId: string, on = host.key) =>
  signed(host, "/v1/account/shares", "PUT", {
    org: orgId,
    project: PROJECT,
    host: on,
  });

const ticket = (host: TestDevice, orgId: string, to: string) =>
  signed(host, "/v1/account/peer-tickets", "POST", { org: orgId, host: to });

describe("the share registry", () => {
  it("shows a teammate's share to the org's other members, never the owner's own", async () => {
    const orgId = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    const mei = await registered(app, MEI, "host");
    expect((await share(arjun, orgId)).status).toBe(204);

    const seen = await body(
      await signed(mei, "/v1/account/shares"),
      "ShareRegistry",
    );
    expect(seen.orgs).toHaveLength(1);
    expect(seen.orgs[0]?.shares).toEqual([
      expect.objectContaining({ project: PROJECT, host: arjun.key }),
    ]);
    expect(seen.orgs[0]?.mine).toEqual([]);
    expect(seen.orgs[0]?.members.map((member) => member.you)).toEqual([
      false,
      true,
    ]);

    const own = await body(
      await signed(arjun, "/v1/account/shares"),
      "ShareRegistry",
    );
    expect(own.orgs[0]?.shares).toEqual([]);
    expect(own.orgs[0]?.mine).toHaveLength(1);
    expect(
      (await events(database))
        .filter((row) => row.type === "shares.changed")
        .map((row) => row.user_id)
        .sort(),
    ).toEqual([ARJUN, MEI]);
  });

  it("refuses a share with an org whose plan lapsed, or on a host of someone else", async () => {
    const lapsed = await org(false);
    const arjun = await registered(app, ARJUN, "host");
    const mei = await registered(app, MEI, "host");
    expect((await share(arjun, lapsed)).status).toBe(404);
    const paid = await org(true);
    expect((await share(arjun, paid, mei.key)).status).toBe(404);
    const seen = await body(
      await signed(mei, "/v1/account/shares"),
      "ShareRegistry",
    );
    expect(seen.orgs.map((one) => one.org)).toEqual([paid]);
  });

  it("forgets a member's shares when they leave the org or unshare", async () => {
    const orgId = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    const mei = await registered(app, MEI, "host");
    await share(arjun, orgId);
    expect(
      (
        await signed(arjun, "/v1/account/shares/remove", "POST", {
          org: orgId,
          project: PROJECT,
        })
      ).status,
    ).toBe(204);
    expect((await ticket(mei, orgId, arjun.key)).status).toBe(404);
    await share(arjun, orgId);
    await database.pool.query("delete from org_users where user_id = $1", [
      ARJUN,
    ]);
    expect((await ticket(mei, orgId, arjun.key)).status).toBe(404);
  });
});

describe("a share's one registration", () => {
  const RENAMED = "cd".repeat(32);
  const registrations = () =>
    database.db
      .selectFrom("org_shares")
      .innerJoin("org_users", "org_users.id", "org_shares.member_id")
      .select(["org_users.org_id as org", "org_shares.project"])
      .where("org_users.user_id", "=", ARJUN)
      .execute();

  it("is not brought back by a move or rename once it is gone", async () => {
    const orgId = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    const moved = await signed(arjun, "/v1/account/shares/move", "POST", {
      org: orgId,
      project: PROJECT,
      host: arjun.key,
    });
    expect(moved.status).toBe(409);
    const renamed = await signed(arjun, "/v1/account/shares/rename", "POST", {
      from: PROJECT,
      project: RENAMED,
    });
    expect(renamed.status).toBe(409);
    expect(await registrations()).toEqual([]);
  });

  it("leaves the org it was in when it is shared with another", async () => {
    const first = await org(true);
    const second = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    expect((await share(arjun, first)).status).toBe(204);
    expect((await share(arjun, second)).status).toBe(204);
    expect(await registrations()).toEqual([{ org: second, project: PROJECT }]);
  });

  it("stays one when Shares to different orgs race", async () => {
    const orgs = [await org(true), await org(true), await org(true)];
    const arjun = await registered(app, ARJUN, "host");
    const answers = await Promise.all(orgs.map((one) => share(arjun, one)));
    expect(answers.map((answer) => answer.status)).not.toContain(500);
    expect(await registrations()).toHaveLength(1);
  });

  it("follows a rename in an org whose plan lapsed", async () => {
    const lapsed = await org(false);
    const arjun = await registered(app, ARJUN, "host");
    const { id } = await database.db
      .selectFrom("org_users")
      .select("id")
      .where("org_id", "=", lapsed)
      .where("user_id", "=", ARJUN)
      .executeTakeFirstOrThrow();
    await database.db
      .insertInto("org_shares")
      .values({
        member_id: id,
        user_id: ARJUN,
        project: PROJECT,
        host: arjun.key,
      })
      .execute();
    const renamed = await signed(arjun, "/v1/account/shares/rename", "POST", {
      from: PROJECT,
      project: RENAMED,
    });
    expect(renamed.status).toBe(204);
    expect(await registrations()).toEqual([{ org: lapsed, project: RENAMED }]);
  });

  it("keeps the later tap when a rename meets one already under the new name", async () => {
    const [a, b] = [await org(true), await org(true)];
    const home = await registered(app, ARJUN, "host");
    const copy = await registered(app, ARJUN, "host");
    expect((await share(home, a)).status).toBe(204);
    const moved = await signed(copy, "/v1/account/shares/move", "POST", {
      org: a,
      project: PROJECT,
      host: copy.key,
    });
    expect(moved.status).toBe(204);
    const rename = { from: PROJECT, project: RENAMED };
    const copyRenamed = await signed(
      copy,
      "/v1/account/shares/rename",
      "POST",
      rename,
    );
    expect(copyRenamed.status).toBe(204);
    expect((await share(home, b)).status).toBe(204);
    const homeRenamed = await signed(
      home,
      "/v1/account/shares/rename",
      "POST",
      rename,
    );
    expect(homeRenamed.status).toBe(204);
    expect(await registrations()).toEqual([{ org: b, project: RENAMED }]);
  });
});

describe("peer tickets", () => {
  it("name the asking member and both hosts, only toward a host that shares with the org", async () => {
    const orgId = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    const mei = await registered(app, MEI, "host");
    const outsider = await registered(app, OUTSIDER, "host");
    expect((await ticket(mei, orgId, arjun.key)).status).toBe(404);
    await share(arjun, orgId);

    const issued = await body(
      await ticket(mei, orgId, arjun.key),
      "PeerTicket",
    );
    expect(issued).toMatchObject({ org: orgId, from: mei.key, to: arjun.key });
    const { signature, ...unsigned } = issued;
    expect(
      verify(
        null,
        Buffer.from(peerMessage(unsigned), "utf8"),
        createPublicKey(joinSigner.privateKey),
        Buffer.from(signature, "hex"),
      ),
    ).toBe(true);

    expect((await ticket(outsider, orgId, arjun.key)).status).toBe(404);
    expect((await ticket(arjun, orgId, arjun.key)).status).toBe(404);
  });

  it("sign the text in the vector the core checks", () => {
    const privateKey = createPrivateKey(join.privateKeyPem);
    const { ticket: expected } = vector;
    const made = signPeerTicket(
      { keyId: expected.keyId, privateKey },
      {
        org: expected.org,
        member: expected.member,
        memberName: expected.memberName,
        from: expected.from,
        to: expected.to,
      },
      expected.issuedAt * 1000,
    );
    expect(made).toEqual(expected);
    const { signature: _signature, ...unsigned } = made;
    expect(peerMessage(unsigned)).toBe(vector.message);
  });
});

describe("org repo allowlist enforcement and approval queue", () => {
  async function asUser(
    userId: string,
    path: string,
    init: { method?: string; json?: unknown } = {},
  ) {
    return caller(app)(path, await sessionToken(userId), init);
  }

  it("enforces org_repo_rules on PUT /v1/account/shares when rules exist, and stays open when none exist", async () => {
    const orgId = await org(true);
    const arjun = await registered(app, ARJUN, "host");
    const mei = await registered(app, MEI, "host");

    // Zero rules: open sharing still works without a repo field.
    expect((await share(arjun, orgId)).status).toBe(204);

    // Add a git_org allowlist rule as owner.
    const added = await asUser(ARJUN, `/v1/orgs/${orgId}/repos`, {
      method: "POST",
      json: { target: "github.com/acme" },
    });
    expect(added.status).toBe(201);

    // Missing repo is rejected with 403.
    const missingRepo = await signed(mei, "/v1/account/shares", "PUT", {
      org: orgId,
      project: PROJECT,
      host: mei.key,
    });
    expect(missingRepo.status).toBe(403);
    expect((await body(missingRepo, "ApiError")).error.message).toBe(
      "This repository is not on Acme's allowed list. Request approval from an org admin.",
    );

    // Unlisted personal repo is rejected with 403.
    const personal = await signed(mei, "/v1/account/shares", "PUT", {
      org: orgId,
      project: PROJECT,
      host: mei.key,
      repo: "github.com/mei-personal/notes",
    });
    expect(personal.status).toBe(403);
    expect((await body(personal, "ApiError")).error.message).toBe(
      "This repository is not on Acme's allowed list. Request approval from an org admin.",
    );

    // Matching repo (including SSH / monorepo subpath forms) is accepted with 204.
    const allowed = await signed(mei, "/v1/account/shares", "PUT", {
      org: orgId,
      project: PROJECT,
      host: mei.key,
      repo: "github.com/acme/mono//packages/web",
    });
    expect(allowed.status).toBe(204);
  });

  it("supports requesting, listing, approving, and denying org repo requests end-to-end", async () => {
    const orgId = await org(true);
    const mei = await registered(app, MEI, "host");
    const arjun = await registered(app, ARJUN, "host");

    // Seed an initial rule so allowlist is active.
    expect(
      (
        await asUser(ARJUN, `/v1/orgs/${orgId}/repos`, {
          method: "POST",
          json: { target: "github.com/acme" },
        })
      ).status,
    ).toBe(201);

    // Rejects git org prefix (must be a specific repo) and already-allowed repo.
    expect(
      (
        await signed(mei, `/v1/orgs/${orgId}/repo-requests`, "POST", {
          target: "github.com/partner",
        })
      ).status,
    ).toBe(400);
    expect(
      (
        await signed(mei, `/v1/orgs/${orgId}/repo-requests`, "POST", {
          target: "github.com/acme/api",
        })
      ).status,
    ).toBe(409);

    // Member submits a repo approval request from their host.
    const createdRes = await signed(
      mei,
      `/v1/orgs/${orgId}/repo-requests`,
      "POST",
      { target: "git@github.com:Partner/SDK.git" },
    );
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "OrgRepoRequest");
    expect(created.target).toBe("github.com/partner/sdk");
    expect(created.status).toBe("pending");

    // Duplicate pending request returns 409.
    expect(
      (
        await signed(mei, `/v1/orgs/${orgId}/repo-requests`, "POST", {
          target: "https://github.com/partner/sdk",
        })
      ).status,
    ).toBe(409);

    // Owner also requests another repo via session.
    const ownerReqRes = await asUser(ARJUN, `/v1/orgs/${orgId}/repo-requests`, {
      method: "POST",
      json: { target: "gitlab.com/vendor/tool" },
    });
    expect(ownerReqRes.status).toBe(201);
    const ownerReq = await body(ownerReqRes, "OrgRepoRequest");

    // Regular member only sees their own pending requests; owner sees all.
    const meiList = await body(
      await asUser(MEI, `/v1/orgs/${orgId}/repo-requests`),
      "OrgRepoRequestList",
    );
    expect(meiList.requests.map((r) => r.target)).toEqual([
      "github.com/partner/sdk",
    ]);

    const ownerList = await body(
      await asUser(ARJUN, `/v1/orgs/${orgId}/repo-requests`),
      "OrgRepoRequestList",
    );
    expect(ownerList.requests.map((r) => r.target)).toEqual([
      "github.com/partner/sdk",
      "gitlab.com/vendor/tool",
    ]);

    // Share registry surfaces requester's own pendingRepoRequests.
    const meiShares = await body(
      await signed(mei, "/v1/account/shares"),
      "ShareRegistry",
    );
    expect(meiShares.orgs[0]?.pendingRepoRequests).toEqual([
      "github.com/partner/sdk",
    ]);
    const arjunShares = await body(
      await signed(arjun, "/v1/account/shares"),
      "ShareRegistry",
    );
    expect(arjunShares.orgs[0]?.pendingRepoRequests).toEqual([
      "gitlab.com/vendor/tool",
    ]);

    // Regular member cannot approve or deny.
    expect(
      (
        await asUser(
          MEI,
          `/v1/orgs/${orgId}/repo-requests/${created.id}/approve`,
          { method: "POST" },
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await asUser(
          MEI,
          `/v1/orgs/${orgId}/repo-requests/${created.id}/deny`,
          { method: "POST" },
        )
      ).status,
    ).toBe(403);

    // Owner approves Mei's request: adds rule atomically and unblocks sharing.
    const approvedRes = await asUser(
      ARJUN,
      `/v1/orgs/${orgId}/repo-requests/${created.id}/approve`,
      { method: "POST" },
    );
    expect(approvedRes.status).toBe(200);
    const approved = await body(approvedRes, "OrgRepoRequest");
    expect(approved.status).toBe("approved");
    expect(approved.decidedAt).toBeTruthy();

    // Re-approving returns 409.
    expect(
      (
        await asUser(
          ARJUN,
          `/v1/orgs/${orgId}/repo-requests/${created.id}/approve`,
          { method: "POST" },
        )
      ).status,
    ).toBe(409);

    // Now Mei can share github.com/partner/sdk!
    expect(
      (
        await signed(mei, "/v1/account/shares", "PUT", {
          org: orgId,
          project: PROJECT,
          host: mei.key,
          repo: "github.com/partner/sdk",
        })
      ).status,
    ).toBe(204);

    // Owner denies the second request.
    const deniedRes = await asUser(
      ARJUN,
      `/v1/orgs/${orgId}/repo-requests/${ownerReq.id}/deny`,
      { method: "POST" },
    );
    expect(deniedRes.status).toBe(200);
    expect((await body(deniedRes, "OrgRepoRequest")).status).toBe("denied");

    // Denied repo is still blocked from sharing.
    expect(
      (
        await signed(arjun, "/v1/account/shares", "PUT", {
          org: orgId,
          project: PROJECT,
          host: arjun.key,
          repo: "gitlab.com/vendor/tool",
        })
      ).status,
    ).toBe(403);

    // Audit log records created, approved, and denied events.
    const auditPage = await body(
      await asUser(ARJUN, `/v1/orgs/${orgId}/audit`),
      "OrgAuditPage",
    );
    const actions = auditPage.entries.map((entry) => entry.action);
    expect(actions).toContain("repo_request_created");
    expect(actions).toContain("repo_request_approved");
    expect(actions).toContain("repo_request_denied");
  });

  it("notifies all org members with orgs.changed and shares.changed when an org repo rule is added", async () => {
    const orgId = await org(true);
    const beforeCount = (await events(database)).length;

    const added = await asUser(ARJUN, `/v1/orgs/${orgId}/repos`, {
      method: "POST",
      json: { target: "bitbucket.org/benplat" },
    });
    expect(added.status).toBe(201);

    const emitted = (await events(database))
      .slice(beforeCount)
      .map((row) => ({ userId: row.user_id, type: row.type }));

    expect(emitted).toEqual(
      expect.arrayContaining([
        { userId: ARJUN, type: "orgs.changed" },
        { userId: MEI, type: "orgs.changed" },
        { userId: ARJUN, type: "shares.changed" },
        { userId: MEI, type: "shares.changed" },
      ]),
    );
  });
});

describe("live host presence on org members", () => {
  it("reports online for a live host with zero shared repos, pushes updates, and flips away on disconnect", async () => {
    const running = await runApi(database);
    const prevApp = app;
    app = running.app;
    try {
      const orgId = await org(true);
      const arjun = await registered(app, ARJUN, "host");
      const mei = await registered(app, MEI, "host");
      const meiPhone = await registered(app, MEI, "client");
      const { id: meiMemberId } = await database.db
        .selectFrom("org_users")
        .select("id")
        .where("org_id", "=", orgId)
        .where("user_id", "=", MEI)
        .executeTakeFirstOrThrow();

      const meiOnline = async () => {
        const registry = await body(
          await signed(arjun, "/v1/account/shares"),
          "ShareRegistry",
        );
        expect(registry.orgs[0]?.shares).toEqual([]);
        return registry.orgs[0]?.members.find(
          (member) => member.id === meiMemberId,
        )?.online;
      };

      expect(await meiOnline()).toBe(false);

      const arjunLive = await hostPeer(running.url, arjun);
      await arjunLive.until("ready");

      const phoneLive = await clientPeer(running.url, meiPhone, MEI);
      await phoneLive.until("ready");
      const webLive = await webPeer(running.url, MEI);
      await webLive.until("ready");
      expect(await meiOnline()).toBe(false);
      expect(await arjunLive.quiet(100)).toEqual([]);

      const meiLive = await hostPeer(running.url, mei);
      await meiLive.until("ready");
      expect(await arjunLive.until("presence")).toEqual({
        type: "presence",
        org: orgId,
        member: meiMemberId,
        online: true,
      });
      expect(await meiOnline()).toBe(true);

      meiLive.close();
      await meiLive.closed;
      expect(await arjunLive.until("presence")).toEqual({
        type: "presence",
        org: orgId,
        member: meiMemberId,
        online: false,
      });
      expect(await meiOnline()).toBe(false);

      expect(
        (await events(database)).filter((row) => row.type === "shares.changed"),
      ).toEqual([]);

      arjunLive.close();
      phoneLive.close();
      webLive.close();
      await Promise.all([arjunLive.closed, phoneLive.closed, webLive.closed]);
    } finally {
      app = prevApp;
      await running.stop();
    }
  });
});
