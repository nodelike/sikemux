import { createHash, createHmac, randomBytes, randomUUID } from "node:crypto";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { bodySha256 } from "../src/devices/signature.ts";
import { redactLogPath } from "../src/http.ts";
import {
  MAX_PASSCODE_FAILURES,
  purgeExternalRequests,
} from "../src/requests/store.ts";
import { StashFiles } from "../src/stash/files.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import { APP_ORIGIN, body, log, testApp } from "./support.ts";

const ARJUN = "user_arjun";
const PRIYA = "user_priya";

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let stash: StashFiles;
let host: TestDevice;
let otherHost: TestDevice;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  const dir = mkdtempSync(join(tmpdir(), "sikemux-requests-"));
  stash = new StashFiles({ dir, key: randomBytes(32) });
  app = testApp(database, undefined, { stash });
  host = await registered(app, ARJUN, "host");
  otherHost = await registered(app, PRIYA, "host");
});

afterAll(() => drop());

function asHost(
  device: TestDevice,
  path: string,
  method: string,
  payload?: unknown,
  extraHeaders: Record<string, string> = {},
) {
  const rawBody =
    payload === undefined
      ? ""
      : typeof payload === "string"
        ? payload
        : JSON.stringify(payload);
  const sha = bodySha256(new TextEncoder().encode(rawBody));
  return app.request(path, {
    method,
    ...(method === "GET" || method === "DELETE" ? {} : { body: rawBody }),
    headers: {
      ...(payload !== undefined && typeof payload !== "string"
        ? { "content-type": "application/json" }
        : {}),
      ...extraHeaders,
      authorization: hostAuthorization(device, method, path, rawBody),
      ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
    },
  });
}

async function createHook(device: TestDevice) {
  const token = randomBytes(32).toString("hex");
  const res = await asHost(device, "/v1/hooks", "POST", { token });
  expect(res.status).toBe(201);
  return body(res, "Hook");
}

async function createPage(device: TestDevice) {
  const id = randomBytes(16).toString("base64url");
  const key = randomBytes(32);
  const mac = createHmac("sha256", key)
    .update(`sikemux-share-viewer|v1|${id}`)
    .digest();
  const check = createHash("sha256").update(mac).digest("hex");
  const res = await asHost(device, `/v1/pages/${id}`, "PUT", "c2VhbGVk", {
    "content-type": "application/octet-stream",
    "x-page-viewer-check": check,
  });
  expect(res.status).toBe(200);
  return id;
}

describe("external magic approval links (/v1/requests)", () => {
  it("hashes raw capability tokens in Postgres and never stores raw tokens", async () => {
    const res = await asHost(host, "/v1/requests", "POST", {
      title: "Approve Q4 Vendor MSA",
      summary: "Please review Section 4 indemnity changes.",
      question: "Do you approve the redlined agreement?",
      senderLabel: "NODELIKE Legal",
      recipientLabel: "Acme Counsel",
    });
    expect(res.status).toBe(201);
    const created = await body(res, "ExternalRequestCreated");
    expect(created.url).toBe(`${APP_ORIGIN}/r/${created.token}`);
    expect(created.status).toBe("pending");
    expect(created.passcodeRequired).toBe(false);

    const row = await database.db
      .selectFrom("external_requests")
      .selectAll()
      .where("id", "=", created.id)
      .executeTakeFirstOrThrow();

    const expectedHash = createHash("sha256")
      .update(created.token, "utf8")
      .digest();
    expect(row.token_sha256.equals(expectedHash)).toBe(true);
    expect(JSON.stringify(row)).not.toContain(created.token);
    expect(redactLogPath(`/v1/requests/${created.token}/respond`)).toBe(
      "/v1/requests/-/respond",
    );
  });

  it("isolates external payloads with zero org, user, host, hook, or cross-request leaks", async () => {
    const hook = await createHook(host);
    const pageId = await createPage(host);
    const otherRes = await asHost(otherHost, "/v1/requests", "POST", {
      title: "SECRET OTHER ORG PAYLOAD",
      summary: "TOP SECRET OTHER ACCOUNT",
    });
    expect(otherRes.status).toBe(201);

    // Cross-account page/hook attachment is forbidden.
    const crossPage = await asHost(otherHost, "/v1/requests", "POST", {
      title: "Cross-account page attempt",
      pageId,
    });
    expect(crossPage.status).toBe(403);
    const crossHook = await asHost(otherHost, "/v1/requests", "POST", {
      title: "Cross-account hook attempt",
      hookId: hook.id,
    });
    expect(crossHook.status).toBe(403);

    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Approve Invoice #1042",
      summary: "Scoped invoice summary only.",
      question: "Ready to release payment?",
      pageId,
      hookId: hook.id,
      senderLabel: "Finance Ops",
      recipientLabel: "External CFO",
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");

    // Zero login required to view.
    const viewRes = await app.request(`/v1/requests/${created.token}`);
    expect(viewRes.status).toBe(200);
    expect(viewRes.headers.get("cache-control")).toBe("private, no-store");
    expect(viewRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    const rawJson = await viewRes.clone().text();
    const view = await body(viewRes, "ExternalRequestView");
    expect(view.locked).toBe(false);
    expect(view.title).toBe("Approve Invoice #1042");
    expect(view.summary).toBe("Scoped invoice summary only.");
    expect(view.pageId).toBe(pageId);
    expect(view.canRespond).toBe(true);
    expect(view.canForward).toBe(true);

    // Strict payload isolation checks.
    for (const forbiddenTerm of [
      ARJUN,
      PRIYA,
      host.key,
      hook.id,
      "SECRET OTHER ORG PAYLOAD",
      "TOP SECRET OTHER ACCOUNT",
      "user_id",
      "host_key",
      "hook_id",
      "scope_id",
      "token_sha256",
    ]) {
      expect(rawJson).not.toContain(forbiddenTerm);
    }
  });

  it("supports approve, request_changes, scoped encrypted uploads, single_use enforcement, and webhook callbacks", async () => {
    const hook = await createHook(host);
    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Sign & upload W-9",
      summary: "Upload signed W-9 PDF and approve.",
      hookId: hook.id,
      responsePolicy: "single_use",
      maxUploadBytes: 1024,
      maxUploads: 1,
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");

    // Reject oversized upload (> maxUploadBytes).
    const tooBig = await app.request(`/v1/requests/${created.token}/respond`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        action: "upload",
        upload: {
          filename: "huge.pdf",
          contentType: "application/pdf",
          contentBase64: randomBytes(1500).toString("base64"),
        },
      }),
    });
    expect(tooBig.status).toBe(413);

    // Upload a valid file with path-traversal filename (sanitized to basename).
    const fileBytes = Buffer.from("%PDF-1.7 signed W-9 payload", "utf8");
    const uploadRes = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "upload",
          actorName: "Vendor AP",
          comment: "Attached signed W-9.",
          upload: {
            filename: "../../etc/w9-signed.pdf",
            contentType: "application/pdf",
            contentBase64: fileBytes.toString("base64"),
          },
        }),
      },
    );
    expect(uploadRes.status).toBe(200);
    const uploaded = await body(uploadRes, "ExternalRequestRespondResult");
    expect(uploaded.status).toBe("pending");
    expect(uploaded.upload?.filename).toBe("w9-signed.pdf");
    expect(uploaded.upload?.size).toBe(fileBytes.length);

    // Second upload rejected when maxUploads = 1.
    const overLimit = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "upload",
          upload: {
            filename: "second.pdf",
            contentType: "application/pdf",
            contentBase64: Buffer.from("second").toString("base64"),
          },
        }),
      },
    );
    expect(overLimit.status).toBe(409);

    const uploadedId = uploaded.upload?.id;
    expect(uploadedId).toBeDefined();

    // Owning host can download decrypted upload bytes; other account gets 404.
    const downloadOther = await asHost(
      otherHost,
      `/v1/requests/${created.id}/uploads/${uploadedId ?? ""}`,
      "GET",
    );
    expect(downloadOther.status).toBe(404);
    const downloadOwner = await asHost(
      host,
      `/v1/requests/${created.id}/uploads/${uploadedId ?? ""}`,
      "GET",
    );
    expect(downloadOwner.status).toBe(200);
    expect(Buffer.from(await downloadOwner.arrayBuffer())).toEqual(fileBytes);

    // Approve completes single_use request.
    const approveRes = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "approve",
          actorName: "Vendor AP",
          comment: "Looks good!",
        }),
      },
    );
    expect(approveRes.status).toBe(200);
    const approved = await body(approveRes, "ExternalRequestRespondResult");
    expect(approved.status).toBe("approved");

    // Second decision on single_use link is rejected.
    const secondDecision = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "request_changes",
          comment: "Actually wait",
        }),
      },
    );
    expect(secondDecision.status).toBe(409);

    // Both upload and approve enqueued webhook callbacks tagged untrusted_external.
    const deliveries = await database.db
      .selectFrom("hook_deliveries")
      .select(["headers", "body"])
      .where("hook_id", "=", hook.id)
      .orderBy("id", "asc")
      .execute();
    expect(deliveries).toHaveLength(2);
    const [firstDelivery, secondDelivery] = deliveries;
    expect(firstDelivery).toBeDefined();
    expect(secondDelivery).toBeDefined();
    expect(firstDelivery?.headers).toEqual(
      expect.arrayContaining([
        { name: "x-sikemux-trust", value: "untrusted_external" },
        { name: "x-sikemux-event", value: "external_request.responded" },
      ]),
    );
    const firstPayload = JSON.parse(
      (firstDelivery?.body ?? Buffer.alloc(0)).toString("utf8"),
    );
    const secondPayload = JSON.parse(
      (secondDelivery?.body ?? Buffer.alloc(0)).toString("utf8"),
    );
    expect(firstPayload.action).toBe("upload");
    expect(firstPayload.upload.filename).toBe("w9-signed.pdf");
    expect(secondPayload.action).toBe("approve");
    expect(secondPayload.comment).toBe("Looks good!");
  });

  it("enforces passcode verification, hides payload while locked, and locks out after repeated wrong attempts", async () => {
    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Board Resolution Sign-Off",
      summary: "Confidential resolution text",
      question: "Do you sign off?",
      passcode: "847291",
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");
    expect(created.passcodeRequired).toBe(true);

    // Verify raw passcode is never stored in DB.
    const dbRow = await database.db
      .selectFrom("external_requests")
      .select(["passcode_hash"])
      .where("id", "=", created.id)
      .executeTakeFirstOrThrow();
    expect(dbRow.passcode_hash).toMatch(/^scrypt\$/);
    expect(dbRow.passcode_hash).not.toContain("847291");

    // GET without passcode returns locked preview with zero payload fields.
    const lockedRes = await app.request(`/v1/requests/${created.token}`);
    expect(lockedRes.status).toBe(200);
    const lockedView = await body(lockedRes, "ExternalRequestView");
    expect(lockedView.locked).toBe(true);
    expect(lockedView.summary).toBeUndefined();
    expect(lockedView.question).toBeUndefined();
    expect(lockedView.responses).toBeUndefined();

    // Respond without passcode fails with 403.
    const noPassRespond = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ action: "approve" }),
      },
    );
    expect(noPassRespond.status).toBe(403);

    // Wrong passcode fails until lockout triggers 429 with Retry-After.
    for (let i = 1; i < MAX_PASSCODE_FAILURES; i++) {
      const wrong = await app.request(`/v1/requests/${created.token}`, {
        headers: { "x-request-passcode": `00000${i}` },
      });
      expect(wrong.status).toBe(403);
    }
    const lockedOut = await app.request(`/v1/requests/${created.token}`, {
      headers: { "x-request-passcode": "999999" },
    });
    expect(lockedOut.status).toBe(429);
    expect(Number(lockedOut.headers.get("retry-after"))).toBeGreaterThan(0);

    // Even the right passcode is refused while locked out.
    const duringLockout = await app.request(`/v1/requests/${created.token}`, {
      headers: { "x-request-passcode": "847291" },
    });
    expect(duringLockout.status).toBe(429);

    // After lockout expires, right passcode unlocks and resets failures.
    await database.db
      .updateTable("external_requests")
      .set({ passcode_locked_until: new Date(Date.now() - 1000) })
      .where("id", "=", created.id)
      .execute();

    const unlockedRes = await app.request(`/v1/requests/${created.token}`, {
      headers: { "x-request-passcode": "847291" },
    });
    expect(unlockedRes.status).toBe(200);
    const unlocked = await body(unlockedRes, "ExternalRequestView");
    expect(unlocked.locked).toBe(false);
    expect(unlocked.summary).toBe("Confidential resolution text");
  });

  it("mints delegated child token on forward, records delegation chain, revokes parent, and enforces maxForwardDepth", async () => {
    const hook = await createHook(host);
    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Security Questionnaire Review",
      summary: "Please answer and approve.",
      recipientLabel: "Alex (Sales)",
      hookId: hook.id,
      passcode: "2468",
      maxForwardDepth: 2,
    });
    expect(createdRes.status).toBe(201);
    const root = await body(createdRes, "ExternalRequestCreated");

    // Hop 1: Alex -> Priya (Security)
    const fwd1Res = await app.request(`/v1/requests/${root.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        recipientLabel: "Priya (Security)",
        actorName: "Alex",
        note: "Can you review SOC2 items?",
        passcode: "2468",
      }),
    });
    expect(fwd1Res.status).toBe(201);
    const fwd1 = await body(fwd1Res, "ExternalRequestForwardResult");
    expect(fwd1.parentRequestId).toBe(root.id);
    expect(fwd1.forwardDepth).toBe(1);
    expect(fwd1.delegationChain).toHaveLength(1);
    expect(fwd1.delegationChain[0]?.toLabel).toBe("Priya (Security)");
    expect(fwd1.token).not.toBe(root.token);

    // Parent token is now revoked/forwarded and rejected on GET, respond, and forward.
    expect((await app.request(`/v1/requests/${root.token}`)).status).toBe(410);
    expect(
      (
        await app.request(`/v1/requests/${root.token}/respond`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ action: "approve", passcode: "2468" }),
        })
      ).status,
    ).toBe(410);
    expect(
      (
        await app.request(`/v1/requests/${root.token}/forward`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            recipientLabel: "Someone Else",
            passcode: "2468",
          }),
        })
      ).status,
    ).toBe(410);

    // Child token inherited passcode and shows delegation chain when unlocked.
    const childLocked = await app.request(`/v1/requests/${fwd1.token}`);
    expect((await body(childLocked, "ExternalRequestView")).locked).toBe(true);
    const childUnlocked = await app.request(`/v1/requests/${fwd1.token}`, {
      headers: { "x-request-passcode": "2468" },
    });
    expect(childUnlocked.status).toBe(200);
    const childView = await body(childUnlocked, "ExternalRequestView");
    expect(childView.delegationChain).toHaveLength(1);
    expect(childView.forwardDepth).toBe(1);

    // Hop 2: Priya -> General Counsel (reaches maxForwardDepth = 2)
    const fwd2Res = await app.request(`/v1/requests/${fwd1.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        recipientLabel: "General Counsel",
        actorName: "Priya",
        passcode: "2468",
        newPasscode: "9753",
      }),
    });
    expect(fwd2Res.status).toBe(201);
    const fwd2 = await body(fwd2Res, "ExternalRequestForwardResult");
    expect(fwd2.forwardDepth).toBe(2);
    expect(fwd2.delegationChain).toHaveLength(2);

    // Hop 3 rejected because maxForwardDepth = 2 is reached.
    const fwd3Res = await app.request(`/v1/requests/${fwd2.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        recipientLabel: "Outside Counsel",
        passcode: "9753",
      }),
    });
    expect(fwd3Res.status).toBe(409);

    // Final delegate responds with request_changes using newPasscode.
    const rcRes = await app.request(`/v1/requests/${fwd2.token}/respond`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        action: "request_changes",
        actorName: "General Counsel",
        comment: "Please cap liability at 12 months of fees.",
        passcode: "9753",
      }),
    });
    expect(rcRes.status).toBe(200);
    const rc = await body(rcRes, "ExternalRequestRespondResult");
    expect(rc.status).toBe("changes_requested");

    // Verify child token raw value is never persisted.
    const childDb = await database.db
      .selectFrom("external_requests")
      .selectAll()
      .where("id", "=", fwd2.childRequestId)
      .executeTakeFirstOrThrow();
    expect(JSON.stringify(childDb)).not.toContain(fwd2.token);
  });

  it("rejects expired and revoked links and cascades revocation across forwarded children", async () => {
    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Expiring approval",
      ttlSeconds: 60,
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");

    // Simulate expiry.
    await database.db
      .updateTable("external_requests")
      .set({ expires_at: new Date(Date.now() - 5_000) })
      .where("id", "=", created.id)
      .execute();

    expect((await app.request(`/v1/requests/${created.token}`)).status).toBe(
      410,
    );
    expect(
      (
        await app.request(`/v1/requests/${created.token}/respond`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ action: "approve" }),
        })
      ).status,
    ).toBe(410);

    // Create another, forward it, then revoke by root id with cascade=true.
    const liveRes = await asHost(host, "/v1/requests", "POST", {
      title: "Revocable approval",
    });
    const live = await body(liveRes, "ExternalRequestCreated");
    const fwdRes = await app.request(`/v1/requests/${live.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ recipientLabel: "Delegate B" }),
    });
    const fwd = await body(fwdRes, "ExternalRequestForwardResult");

    // Unauthenticated revoke is rejected.
    expect(
      (
        await app.request(`/v1/requests/${live.token}/revoke`, {
          method: "POST",
        })
      ).status,
    ).toBe(401);

    // Cross-account revoke gets 404.
    expect(
      (await asHost(otherHost, `/v1/requests/${live.id}/revoke`, "POST"))
        .status,
    ).toBe(404);

    // Owner revokes root -> cascades to active child link!
    const revokeRes = await asHost(
      host,
      `/v1/requests/${live.id}/revoke`,
      "POST",
      { cascade: true },
    );
    expect(revokeRes.status).toBe(200);
    const revoked = await body(revokeRes, "ExternalRequestRevokeResult");
    expect(revoked.status).toBe("revoked");
    expect(revoked.revokedCount).toBeGreaterThanOrEqual(1);

    expect((await app.request(`/v1/requests/${fwd.token}`)).status).toBe(410);

    // Purge cleans old expired/revoked requests (> 30d).
    await database.db
      .updateTable("external_requests")
      .set({
        expires_at: new Date(Date.now() - 40 * 24 * 60 * 60 * 1000),
        revoked_at: new Date(Date.now() - 40 * 24 * 60 * 60 * 1000),
      })
      .where("id", "=", created.id)
      .execute();
    await purgeExternalRequests(database.db, stash, log);
    const gone = await database.db
      .selectFrom("external_requests")
      .select("id")
      .where("id", "=", created.id)
      .executeTakeFirst();
    expect(gone).toBeUndefined();
  });

  it("resets passcode failure count after lockout expires, supports non-ASCII upload downloads, carries upload caps across forwards, and serializes forward vs cascade revoke", async () => {
    // 1. Passcode lockout expiry resets failure counter to 1 instead of re-locking immediately.
    const lockedRes = await asHost(host, "/v1/requests", "POST", {
      title: "Passcode lockout reset test",
      passcode: "7788",
      maxUploads: 0,
    });
    expect(lockedRes.status).toBe(201);
    const lockedReq = await body(lockedRes, "ExternalRequestCreated");
    expect(lockedReq.maxUploads).toBe(0);

    // Exhaust 5 wrong attempts to trigger lockout (HTTP 429 on 5th).
    for (let i = 0; i < 4; i++) {
      expect(
        (
          await app.request(`/v1/requests/${lockedReq.token}`, {
            headers: { "x-request-passcode": "0000" },
          })
        ).status,
      ).toBe(403);
    }
    expect(
      (
        await app.request(`/v1/requests/${lockedReq.token}`, {
          headers: { "x-request-passcode": "0000" },
        })
      ).status,
    ).toBe(429);

    // Even the correct passcode is rejected while locked.
    expect(
      (
        await app.request(`/v1/requests/${lockedReq.token}`, {
          headers: { "x-request-passcode": "7788" },
        })
      ).status,
    ).toBe(429);

    // Expire the lockout window in Postgres; a subsequent wrong attempt must get 403 (failures=1), NOT 429.
    await database.db
      .updateTable("external_requests")
      .set({ passcode_locked_until: new Date(Date.now() - 1000) })
      .where("id", "=", lockedReq.id)
      .execute();

    expect(
      (
        await app.request(`/v1/requests/${lockedReq.token}`, {
          headers: { "x-request-passcode": "1111" },
        })
      ).status,
    ).toBe(403);
    const afterReset = await database.db
      .selectFrom("external_requests")
      .select(["passcode_failures", "passcode_locked_until"])
      .where("id", "=", lockedReq.id)
      .executeTakeFirstOrThrow();
    expect(afterReset.passcode_failures).toBe(1);
    expect(afterReset.passcode_locked_until).toBeNull();

    // Correct passcode now unlocks cleanly and clears failures.
    expect(
      (
        await app.request(`/v1/requests/${lockedReq.token}`, {
          headers: { "x-request-passcode": "7788" },
        })
      ).status,
    ).toBe(200);

    // 2. Non-ASCII filename (macOS U+202F narrow no-break space + CJK) downloads cleanly without HTTP 500,
    //    AND forwarding preserves upload_count so maxUploads cannot be multiplied across hops.
    const uploadCapRes = await asHost(host, "/v1/requests", "POST", {
      title: "Upload cap + Unicode filename test",
      maxUploads: 1,
      maxForwardDepth: 2,
    });
    expect(uploadCapRes.status).toBe(201);
    const uploadCapReq = await body(uploadCapRes, "ExternalRequestCreated");

    const fileBytes = Buffer.from("signed-pdf-bytes", "utf8");
    const unicodeName = "Screenshot 2026-12-28 at 10.30\u202FAM 契約.png";
    const upRes = await app.request(
      `/v1/requests/${uploadCapReq.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "upload",
          upload: {
            filename: unicodeName,
            contentType: "image/png",
            contentBase64: fileBytes.toString("base64"),
          },
        }),
      },
    );
    expect(upRes.status).toBe(200);
    const upResult = await body(upRes, "ExternalRequestRespondResult");
    const uploadId = upResult.upload?.id;
    expect(uploadId).toBeTruthy();

    const dlRes = await asHost(
      host,
      `/v1/requests/${uploadCapReq.id}/uploads/${uploadId ?? ""}`,
      "GET",
    );
    expect(dlRes.status).toBe(200);
    const disposition = dlRes.headers.get("content-disposition") ?? "";
    expect(disposition).toContain('attachment; filename="');
    expect(disposition).toContain(
      `filename*=UTF-8''${encodeURIComponent(unicodeName)}`,
    );
    expect(Buffer.from(await dlRes.arrayBuffer()).toString("utf8")).toBe(
      "signed-pdf-bytes",
    );

    // Forward after hitting maxUploads=1 -> child inherits upload_count=1 and cannot upload more.
    const fwdRes = await app.request(
      `/v1/requests/${uploadCapReq.token}/forward`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ recipientLabel: "Second Reviewer" }),
      },
    );
    expect(fwdRes.status).toBe(201);
    const fwd = await body(fwdRes, "ExternalRequestForwardResult");
    const childViewRes = await app.request(`/v1/requests/${fwd.token}`);
    expect(childViewRes.status).toBe(200);
    const childView = await body(childViewRes, "ExternalRequestView");
    expect(childView.remainingUploads).toBe(0);

    const extraUpRes = await app.request(`/v1/requests/${fwd.token}/respond`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        action: "upload",
        upload: {
          filename: "extra.txt",
          contentType: "text/plain",
          contentBase64: Buffer.from("nope").toString("base64"),
        },
      }),
    });
    expect(extraUpRes.status).toBe(409);

    // 3. Concurrent forward + cascade revoke serialized on root_request_id: zero orphaned active children.
    const raceRes = await asHost(host, "/v1/requests", "POST", {
      title: "Forward vs cascade revoke race",
      maxForwardDepth: 2,
    });
    const raceReq = await body(raceRes, "ExternalRequestCreated");
    const [raceFwd, raceRevoke] = await Promise.all([
      app.request(`/v1/requests/${raceReq.token}/forward`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ recipientLabel: "Concurrent Delegate" }),
      }),
      asHost(host, `/v1/requests/${raceReq.id}/revoke`, "POST", {
        cascade: true,
      }),
    ]);
    expect(raceRevoke.status).toBe(200);
    expect([201, 410]).toContain(raceFwd.status);

    const activeInChain = await database.db
      .selectFrom("external_requests")
      .select(["id", "status", "revoked_at"])
      .where("root_request_id", "=", raceReq.id)
      .where("revoked_at", "is", null)
      .execute();
    expect(activeInChain).toHaveLength(0);
  });

  it("rejects attaching non-public org-only pages to external /r/ requests", async () => {
    const orgId = randomUUID();
    await database.db
      .insertInto("orgs")
      .values({
        id: orgId,
        name: "Acme Corp",
        created_by: ARJUN,
      })
      .execute();
    await database.db
      .insertInto("org_users")
      .values({
        org_id: orgId,
        user_id: ARJUN,
        role: "user",
        invited_by: null,
        owns: [],
      })
      .execute();

    const orgPageId = randomBytes(16).toString("base64url");
    const key = randomBytes(32);
    const mac = createHmac("sha256", key)
      .update(`sikemux-share-viewer|v1|${orgPageId}`)
      .digest();
    const check = createHash("sha256").update(mac).digest("hex");
    const putOrgPage = await asHost(
      host,
      `/v1/pages/${orgPageId}`,
      "PUT",
      "c2VhbGVkLW9yZw",
      {
        "content-type": "application/octet-stream",
        "x-page-viewer-check": check,
        "x-page-access": "org",
        "x-page-org-id": orgId,
      },
    );
    expect(putOrgPage.status).toBe(200);

    const rejected = await asHost(host, "/v1/requests", "POST", {
      title: "External Vendor Review",
      pageId: orgPageId,
    });
    expect(rejected.status).toBe(400);
    expect(await rejected.json()).toMatchObject({
      error: { code: "attached_page_not_public" },
    });
  });
});
