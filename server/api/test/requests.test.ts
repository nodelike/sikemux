import { createHash, createHmac, randomBytes, randomUUID } from "node:crypto";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import {
  attachRequestKey,
  downloadExternalRequestFile,
  ExternalRequestClientError,
  fetchExternalRequest,
  forwardExternalRequestLink,
  parseRequestLink,
  randomRequestId,
  requestCipher,
  submitExternalRequestResponse,
} from "../../app/src/share/requestClient.ts";
import {
  randomRequestKey,
  type RequestCipherRole,
} from "../../../shared/share/requestCipher.ts";
import { sha256Hex, toStandardBase64 } from "../../../shared/share/cipher.ts";
import type { Database } from "../src/db.ts";
import { bodySha256 } from "../src/devices/signature.ts";
import { redactLogPath } from "../src/http.ts";
import {
  MAX_PASSCODE_FAILURES,
  MAX_SENDER_UPLOADS_PER_REQUEST,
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
import { sessionToken } from "./tokens.ts";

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

  it("supports reply action, atomic decision/reply + multiple files, sender posts/revisions, agent status, recipient file downloads, and full thread history across forwards", async () => {
    const hook = await createHook(host);
    const pageV1 = await createPage(host);
    const pageV2 = await createPage(host);

    const openingFileBytes = Buffer.from("Opening specification v1", "utf8");
    const createdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Review Q4 Partnership Agreement",
      summary: "Please review and comment before signing.",
      question: "Approve or request changes?",
      senderLabel: "Maya Patel",
      recipientLabel: "Alex Rivera",
      pageId: pageV1,
      pageRevision: "v1",
      hookId: hook.id,
      maxUploads: 3,
      uploads: [
        {
          filename: "agreement-v1.txt",
          contentType: "text/plain",
          contentBase64: openingFileBytes.toString("base64"),
        },
      ],
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");
    expect(created.pageRevision).toBe("v1");
    expect(created.uploads).toHaveLength(1);
    const openingUploadId = created.uploads?.[0]?.id ?? "";

    // Opening createdAt is present on GET and opening sender upload does not consume recipient quota.
    const view1Res = await app.request(`/v1/requests/${created.token}`);
    expect(view1Res.status).toBe(200);
    const view1 = await body(view1Res, "ExternalRequestView");
    expect(view1.createdAt).toBe(created.createdAt);
    expect(view1.remainingUploads).toBe(3);
    expect(view1.uploads).toHaveLength(1);
    expect(view1.uploads?.[0]?.authorRole).toBe("sender");

    // Empty reply is rejected.
    const emptyReply = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ action: "reply" }),
      },
    );
    expect(emptyReply.status).toBe(400);

    // 1. Reply action without finalizing single_use decision.
    const replyRes = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "reply",
          actorName: "Alex Rivera",
          comment: "Quick question: can we bump the cap to 2x?",
        }),
      },
    );
    expect(replyRes.status).toBe(200);
    const replyBody = await body(replyRes, "ExternalRequestRespondResult");
    expect(replyBody.status).toBe("pending");
    expect(replyBody.action).toBe("reply");

    // 2. Atomic request_changes + 2 files in one submission.
    const redlineA = Buffer.from("Redline section 4", "utf8");
    const redlineB = Buffer.from("Exhibit B edits", "utf8");
    const atomicRes = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "request_changes",
          actorName: "Alex Rivera",
          comment: "See both attached files for required edits.",
          uploads: [
            {
              filename: "redline-s4.txt",
              contentType: "text/plain",
              contentBase64: redlineA.toString("base64"),
            },
            {
              filename: "exhibit-b.txt",
              contentType: "text/plain",
              contentBase64: redlineB.toString("base64"),
            },
          ],
        }),
      },
    );
    expect(atomicRes.status).toBe(200);
    const atomicBody = await body(atomicRes, "ExternalRequestRespondResult");
    expect(atomicBody.status).toBe("changes_requested");
    expect(atomicBody.uploads).toHaveLength(2);
    const recipientUploadId = atomicBody.uploads?.[0]?.id ?? "";

    // 3. Agent status update: working.
    const statusRes = await asHost(
      host,
      `/v1/requests/${created.id}/status`,
      "PATCH",
      {
        state: "working",
        label: "Incorporating Section 4 redline",
      },
    );
    expect(statusRes.status).toBe(200);
    const statusBody = await body(
      statusRes,
      "ExternalRequestAgentStatusResult",
    );
    expect(statusBody.agentStatus.state).toBe("working");
    expect(statusBody.agentStatus.label).toBe(
      "Incorporating Section 4 redline",
    );

    // Cross-account status/message attempts get 404.
    expect(
      (
        await asHost(otherHost, `/v1/requests/${created.id}/status`, "PATCH", {
          state: "idle",
        })
      ).status,
    ).toBe(404);
    expect(
      (
        await asHost(otherHost, `/v1/requests/${created.id}/messages`, "POST", {
          comment: "intruder",
        })
      ).status,
    ).toBe(404);

    // 4. Sender posts a revision (`revise`) with updated page + sender attachment + idle agent status.
    //    Reopens `changes_requested` -> `pending` and does NOT consume recipient upload quota!
    const senderFollowupFile = Buffer.from("Clean v2 agreement", "utf8");
    const senderPostRes = await asHost(
      host,
      `/v1/requests/${created.id}/messages`,
      "POST",
      {
        kind: "revise",
        actorName: "Contract Agent",
        isAgent: true,
        comment: "Applied both edits in v2.",
        pageId: pageV2,
        pageRevision: "v2",
        uploads: [
          {
            filename: "agreement-v2.txt",
            contentType: "text/plain",
            contentBase64: senderFollowupFile.toString("base64"),
          },
        ],
        agentStatus: { state: "idle" },
      },
    );
    expect(senderPostRes.status).toBe(201);
    const senderPost = await body(
      senderPostRes,
      "ExternalRequestSenderMessageResult",
    );
    expect(senderPost.entry.action).toBe("revise");
    expect(senderPost.entry.authorRole).toBe("sender");
    expect(senderPost.entry.isAgent).toBe(true);
    expect(senderPost.pageId).toBe(pageV2);
    expect(senderPost.pageRevision).toBe("v2");
    const senderUploadId = senderPost.entry.uploads?.[0]?.id ?? "";

    // 5. Forward link -> child sees COMPLETE prior thread history, root createdAt, updated page & agentStatus!
    // Wait 15ms so child created_at differs from root created_at.
    await new Promise((r) => setTimeout(r, 15));
    const fwdRes = await app.request(`/v1/requests/${created.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        recipientLabel: "Priya (GC)",
        actorName: "Alex Rivera",
        note: "Please give final sign-off on v2.",
      }),
    });
    expect(fwdRes.status).toBe(201);
    const fwd = await body(fwdRes, "ExternalRequestForwardResult");

    // Parent link now returns HTTP 410 with specific code `request_forwarded`.
    const parentGone = await app.request(`/v1/requests/${created.token}`);
    expect(parentGone.status).toBe(410);
    expect(await parentGone.json()).toMatchObject({
      error: { code: "request_forwarded" },
    });

    const childViewRes = await app.request(`/v1/requests/${fwd.token}`);
    expect(childViewRes.status).toBe(200);
    const childView = await body(childViewRes, "ExternalRequestView");
    expect(childView.createdAt).toBe(created.createdAt);
    expect(childView.rootRequestId).toBe(created.id);
    expect(childView.pageId).toBe(pageV2);
    expect(childView.pageRevision).toBe("v2");
    expect(childView.pageUpdatedAt).toBeTruthy();
    expect(childView.agentStatus?.state).toBe("idle");
    // Remaining uploads is 1 (3 max - 2 recipient uploads; sender's 2 uploads did NOT consume quota).
    expect(childView.remainingUploads).toBe(1);
    // All 4 prior entries (reply, request_changes, revise, forward) appear in order!
    expect(childView.responses?.map((r) => r.action)).toEqual([
      "reply",
      "request_changes",
      "revise",
      "forward",
    ]);
    expect(childView.uploads).toHaveLength(4);

    // 6. Recipient on forwarded link can download opening, recipient, AND sender follow-up files!
    for (const [uid, expectedBytes] of [
      [openingUploadId, openingFileBytes],
      [recipientUploadId, redlineA],
      [senderUploadId, senderFollowupFile],
    ] as const) {
      const dl = await app.request(`/v1/requests/${fwd.token}/files/${uid}`);
      expect(dl.status).toBe(200);
      expect(Buffer.from(await dl.arrayBuffer())).toEqual(expectedBytes);
    }

    // Cross-thread download is isolated (404).
    const otherReqRes = await asHost(host, "/v1/requests", "POST", {
      title: "Unrelated thread",
    });
    const otherReq = await body(otherReqRes, "ExternalRequestCreated");
    const crossDl = await app.request(
      `/v1/requests/${otherReq.token}/files/${senderUploadId}`,
    );
    expect(crossDl.status).toBe(404);

    // Atomic quota enforcement: remainingUploads is 1, so attaching 2 files fails atomically with 409!
    const overQuota = await app.request(`/v1/requests/${fwd.token}/respond`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        action: "approve",
        actorName: "Priya (GC)",
        uploads: [
          {
            filename: "a.txt",
            contentType: "text/plain",
            contentBase64: Buffer.from("a").toString("base64"),
          },
          {
            filename: "b.txt",
            contentType: "text/plain",
            contentBase64: Buffer.from("b").toString("base64"),
          },
        ],
      }),
    });
    expect(overQuota.status).toBe(409);

    // Sender post using root id AFTER forward targets active head cleanly!
    const postAfterFwd = await asHost(
      host,
      `/v1/requests/${created.id}/messages`,
      "POST",
      {
        actorName: "Maya Patel",
        comment: "Thanks Priya, let us know if anything else is needed.",
      },
    );
    expect(postAfterFwd.status).toBe(201);
    const postAfterFwdBody = await body(
      postAfterFwd,
      "ExternalRequestSenderMessageResult",
    );
    expect(postAfterFwdBody.requestId).toBe(fwd.childRequestId);
  });

  it("returns distinct HTTP 410 codes (request_expired, request_withdrawn, request_forwarded) while preserving zero-oracle 404, plus machine-readable lockout timing and CORS Retry-After", async () => {
    // Unknown token -> 404 not_found (zero oracle).
    const unknown = await app.request(`/v1/requests/${"x".repeat(43)}`);
    expect(unknown.status).toBe(404);
    expect(await unknown.json()).toMatchObject({
      error: { code: "not_found" },
    });

    // Expired -> 410 request_expired.
    const expRes = await asHost(host, "/v1/requests", "POST", {
      title: "Will expire",
      ttlSeconds: 60,
    });
    const expReq = await body(expRes, "ExternalRequestCreated");
    await database.db
      .updateTable("external_requests")
      .set({ expires_at: new Date(Date.now() - 5000) })
      .where("id", "=", expReq.id)
      .execute();
    const expView = await app.request(`/v1/requests/${expReq.token}`);
    expect(expView.status).toBe(410);
    expect(await expView.json()).toMatchObject({
      error: { code: "request_expired" },
    });

    // Withdrawn -> 410 request_withdrawn.
    const wdRes = await asHost(host, "/v1/requests", "POST", {
      title: "Will withdraw",
    });
    const wdReq = await body(wdRes, "ExternalRequestCreated");
    await asHost(host, `/v1/requests/${wdReq.id}/revoke`, "POST", {});
    const wdView = await app.request(`/v1/requests/${wdReq.token}`);
    expect(wdView.status).toBe(410);
    expect(await wdView.json()).toMatchObject({
      error: { code: "request_withdrawn" },
    });

    // Lockout timing on 429 + CORS exposeHeaders includes retry-after + locked GET returns lockedUntil.
    const pinRes = await asHost(host, "/v1/requests", "POST", {
      title: "Passcode lockout timing",
      passcode: "5511",
    });
    const pinReq = await body(pinRes, "ExternalRequestCreated");
    for (let i = 1; i < MAX_PASSCODE_FAILURES; i++) {
      expect(
        (
          await app.request(`/v1/requests/${pinReq.token}`, {
            headers: { "x-request-passcode": `999${i}` },
          })
        ).status,
      ).toBe(403);
    }
    const locked429 = await app.request(`/v1/requests/${pinReq.token}`, {
      headers: {
        origin: APP_ORIGIN,
        "x-request-passcode": "0000",
      },
    });
    expect(locked429.status).toBe(429);
    const retryHeader = Number(locked429.headers.get("retry-after"));
    expect(retryHeader).toBeGreaterThan(0);
    expect(
      (locked429.headers.get("access-control-expose-headers") ?? "")
        .toLowerCase()
        .includes("retry-after"),
    ).toBe(true);
    const errBody = await body(locked429, "ApiError");
    expect(errBody.error.code).toBe("rate_limited");
    expect(errBody.error.lockoutReason).toBe("passcode_attempts");
    expect(errBody.error.retryAfterSeconds).toBeGreaterThan(0);
    expect(Date.parse(errBody.error.lockedUntil ?? "")).toBeGreaterThan(
      Date.now(),
    );

    // Reloading locked view without passcode header still surfaces lockedUntil & retryAfterSeconds.
    const lockedReload = await app.request(`/v1/requests/${pinReq.token}`);
    expect(lockedReload.status).toBe(200);
    const lockedView = await body(lockedReload, "ExternalRequestView");
    expect(lockedView.locked).toBe(true);
    expect(lockedView.retryAfterSeconds).toBeGreaterThan(0);
    expect(Date.parse(lockedView.lockedUntil ?? "")).toBeGreaterThan(
      Date.now(),
    );
  });

  it("exposes minimal signed-in viewer metadata only to valid session tokens and never fails on invalid tokens", async () => {
    const appWithDirectory = testApp(database, undefined, {
      stash,
      identityDirectory: {
        async profile(userId) {
          if (userId === ARJUN) {
            return {
              name: "Arjun Rao",
              email: "arjun@secret-org.example",
              imageUrl: "https://img.sikemux.test/arjun.png",
            };
          }
          return null;
        },
        async people() {
          return new Map();
        },
        async verifiedEmail() {
          return null;
        },
        async verifiedDomains() {
          return [];
        },
        async signUp() {
          return null;
        },
        async deleteUser() {},
      },
    });

    const hostReq = await appWithDirectory.request("/v1/requests", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: hostAuthorization(
          host,
          "POST",
          "/v1/requests",
          JSON.stringify({ title: "Viewer chip check" }),
        ),
      },
      body: JSON.stringify({ title: "Viewer chip check" }),
    });
    expect(hostReq.status).toBe(201);
    const created = await body(hostReq, "ExternalRequestCreated");

    // Unauthenticated viewer omits `viewer`.
    const anonRes = await appWithDirectory.request(
      `/v1/requests/${created.token}`,
    );
    expect(anonRes.status).toBe(200);
    const anonView = await body(anonRes, "ExternalRequestView");
    expect(anonView.viewer).toBeUndefined();

    // Invalid/expired bearer token does not break public `/r/:token` and omits `viewer`.
    const badBearer = await appWithDirectory.request(
      `/v1/requests/${created.token}`,
      { headers: { authorization: "Bearer not-a-valid-jwt" } },
    );
    expect(badBearer.status).toBe(200);
    expect(
      (await body(badBearer, "ExternalRequestView")).viewer,
    ).toBeUndefined();

    // Valid Clerk/OIDC session JWT returns minimal viewer chip without leaking email/userId.
    const jwt = await sessionToken(ARJUN);
    const signedInRes = await appWithDirectory.request(
      `/v1/requests/${created.token}`,
      { headers: { authorization: `Bearer ${jwt}` } },
    );
    expect(signedInRes.status).toBe(200);
    const rawText = await signedInRes.clone().text();
    const signedInView = await body(signedInRes, "ExternalRequestView");
    expect(signedInView.viewer).toEqual({
      signedIn: true,
      name: "Arjun Rao",
      imageUrl: "https://img.sikemux.test/arjun.png",
    });
    expect(rawText).not.toContain("arjun@secret-org.example");
    expect(rawText).not.toContain(ARJUN);
  });

  it("enforces full #key E2EE across opening, locked preview, replies, atomic uploads, sender posts, agent status, forwards, and AAD tamper rejection", async () => {
    const rootId = randomRequestId();
    const linkKey = randomRequestKey();
    const cipher = requestCipher(rootId, linkKey);

    const previewSealed = await cipher.sealPreview({
      title: "Secret M&A Term Sheet",
      senderLabel: "Maya Patel",
    });
    const payloadSealed = await cipher.sealOpening({
      title: "Secret M&A Term Sheet",
      summary: "Confidential acquisition terms.",
      question: "Approve final numbers?",
      senderLabel: "Maya Patel",
      recipientLabel: "Alex Rivera",
    });

    // Reject plaintext fields on e2ee: true requests.
    const badPlain = await asHost(host, "/v1/requests", "POST", {
      id: rootId,
      e2ee: true,
      title: "Leaked plaintext title",
      payloadSealed,
    });
    expect(badPlain.status).toBe(400);

    // Prepare an encrypted opening upload.
    const openUploadId = randomRequestId();
    const openPlain = new TextEncoder().encode("Confidential Term Sheet v1");
    const openPlainSha = await sha256Hex(openPlain);
    const openMetaSealed = await cipher.sealUploadMeta(openUploadId, "sender", {
      filename: "term-sheet-v1.pdf",
      contentType: "application/pdf",
      size: openPlain.byteLength,
      sha256: openPlainSha,
    });
    const openCipherBytes = await cipher.sealUploadBytes(
      openUploadId,
      "sender",
      openPlain,
    );

    const createdRes = await asHost(host, "/v1/requests", "POST", {
      id: rootId,
      e2ee: true,
      previewSealed,
      payloadSealed,
      passcode: "4242",
      uploads: [
        {
          id: openUploadId,
          encrypted: true,
          metaSealed: openMetaSealed,
          contentBase64: toStandardBase64(openCipherBytes),
        },
      ],
    });
    expect(createdRes.status).toBe(201);
    const created = await body(createdRes, "ExternalRequestCreated");
    expect(created.e2ee).toBe(true);
    expect(created.title).toBe("");

    // Verify Postgres holds ZERO plaintext strings or keys!
    const dbReq = await database.db
      .selectFrom("external_requests")
      .selectAll()
      .where("id", "=", rootId)
      .executeTakeFirstOrThrow();
    const dbUpload = await database.db
      .selectFrom("external_request_uploads")
      .selectAll()
      .where("id", "=", openUploadId)
      .executeTakeFirstOrThrow();
    const dbDump = JSON.stringify({ dbReq, dbUpload });
    for (const secret of [
      "Secret M&A Term Sheet",
      "Confidential acquisition terms",
      "Maya Patel",
      "Alex Rivera",
      "term-sheet-v1.pdf",
      linkKey,
    ]) {
      expect(dbDump).not.toContain(secret);
    }
    expect(dbUpload.filename).toBe("encrypted.bin");
    expect(dbUpload.content_type).toBe("application/octet-stream");
    expect(dbUpload.encrypted).toBe(true);

    // Bridge Hono app.request as a standard fetch implementation for requestClient helpers.
    const appFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const parsed = new URL(url);
      return app.request(`${parsed.pathname}${parsed.search}`, init);
    };

    const fullLinkUrl = attachRequestKey(created.url, linkKey);
    const parsedLink = parseRequestLink(fullLinkUrl);
    expect(parsedLink).toEqual({ token: created.token, key: linkKey });
    if (!parsedLink) throw new Error("expected parsedLink");

    // Locked view decrypts previewSealed locally while withholding opening payload/uploads.
    const lockedDecrypted = await fetchExternalRequest(
      "https://api.sikemux.test",
      parsedLink,
      { fetchImpl: appFetch },
    );
    expect(lockedDecrypted.locked).toBe(true);
    expect(lockedDecrypted.title).toBe("Secret M&A Term Sheet");
    expect(lockedDecrypted.senderLabel).toBe("Maya Patel");
    expect(lockedDecrypted.summary).toBeUndefined();
    expect(lockedDecrypted.uploads).toBeUndefined();

    // Reject plaintext comment/actorName on e2ee respond.
    const plainRespond = await app.request(
      `/v1/requests/${created.token}/respond`,
      {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-request-passcode": "4242",
        },
        body: JSON.stringify({
          action: "reply",
          comment: "Leaked comment",
        }),
      },
    );
    expect(plainRespond.status).toBe(400);

    // Recipient submits encrypted reply + encrypted attachment atomically via requestClient.
    const redlinePlain = new TextEncoder().encode("Encrypted redline bytes");
    const replyResult = await submitExternalRequestResponse(
      "https://api.sikemux.test",
      parsedLink,
      rootId,
      {
        action: "reply",
        actorName: "Alex Rivera",
        text: "Attaching our confidential redline.",
        files: [
          {
            filename: "secret-redline.docx",
            contentType:
              "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            bytes: redlinePlain,
          },
        ],
        passcode: "4242",
        e2ee: true,
        fetchImpl: appFetch,
      },
    );
    expect(replyResult.status).toBe("pending");
    expect(replyResult.uploads).toHaveLength(1);
    expect(replyResult.uploads?.[0]?.filename).toBe("encrypted.bin");

    // Sender posts encrypted follow-up + encrypted agentStatus.
    const senderEntryId = randomRequestId();
    const senderPayloadSealed = await cipher.sealEntry(
      senderEntryId,
      "sender",
      {
        actorName: "Maya Patel",
        text: "Incorporated your redline.",
        fileUpdateLabel: "Updated term sheet (v2)",
      },
    );
    const statusSealed = await cipher.sealAgentStatus({
      actorName: "Deal Desk Agent",
      label: "Checking tax schedules",
    });
    const senderRes = await asHost(
      host,
      `/v1/requests/${rootId}/messages`,
      "POST",
      {
        id: senderEntryId,
        kind: "revise",
        isAgent: true,
        payloadSealed: senderPayloadSealed,
        pageRevision: "v2",
        agentStatus: { state: "working", payloadSealed: statusSealed },
      },
    );
    expect(senderRes.status).toBe(201);

    // Forward link client-side: #key never sent to server, copied onto shareUrl!
    const forwarded = await forwardExternalRequestLink(
      "https://api.sikemux.test",
      parsedLink,
      rootId,
      {
        recipientLabel: "Priya (Board)",
        actorName: "Alex Rivera",
        note: "Ready for board review.",
        passcode: "4242",
        e2ee: true,
        fetchImpl: appFetch,
      },
    );
    expect(forwarded.url).not.toContain("#");
    expect(forwarded.shareUrl).toBe(`${forwarded.url}#${linkKey}`);
    const childLink = parseRequestLink(forwarded.shareUrl);
    if (!childLink) throw new Error("expected childLink");

    // New recipient opens forwarded link and decrypts COMPLETE thread history + agentStatus!
    const unlockedChild = await fetchExternalRequest(
      "https://api.sikemux.test",
      childLink,
      { passcode: "4242", fetchImpl: appFetch },
    );
    expect(unlockedChild.locked).toBe(false);
    expect(unlockedChild.decryptionError).toBeUndefined();
    expect(unlockedChild.title).toBe("Secret M&A Term Sheet");
    expect(unlockedChild.summary).toBe("Confidential acquisition terms.");
    expect(unlockedChild.agentStatus).toMatchObject({
      state: "working",
      actorName: "Deal Desk Agent",
      label: "Checking tax schedules",
    });
    expect(unlockedChild.responses).toHaveLength(3);
    expect(unlockedChild.responses?.[0]).toMatchObject({
      action: "reply",
      authorRole: "recipient",
      actorName: "Alex Rivera",
      text: "Attaching our confidential redline.",
    });
    expect(unlockedChild.responses?.[1]).toMatchObject({
      action: "revise",
      authorRole: "sender",
      isAgent: true,
      actorName: "Maya Patel",
      text: "Incorporated your redline.",
      fileUpdateLabel: "Updated term sheet (v2)",
    });
    expect(unlockedChild.responses?.[2]).toMatchObject({
      action: "forward",
      authorRole: "recipient",
      actorName: "Alex Rivera",
      forwardedToLabel: "Priya (Board)",
      note: "Ready for board review.",
    });
    expect(unlockedChild.delegationChain?.[0]).toMatchObject({
      fromLabel: "Alex Rivera",
      toLabel: "Priya (Board)",
      note: "Ready for board review.",
    });

    // Recipient on forwarded link downloads & decrypts BOTH opening file AND recipient redline!
    const openingUpload = unlockedChild.uploads?.find(
      (u) => u.id === openUploadId,
    );
    if (!openingUpload) throw new Error("expected openingUpload");
    expect(openingUpload.filename).toBe("term-sheet-v1.pdf");
    const dlOpen = await downloadExternalRequestFile(
      "https://api.sikemux.test",
      childLink,
      rootId,
      openingUpload,
      { passcode: "4242", fetchImpl: appFetch },
    );
    expect(new TextDecoder().decode(dlOpen.bytes)).toBe(
      "Confidential Term Sheet v1",
    );

    const recipientUpload = unlockedChild.responses?.[0]?.uploads[0];
    if (!recipientUpload) throw new Error("expected recipientUpload");
    expect(recipientUpload.filename).toBe("secret-redline.docx");
    const dlRedline = await downloadExternalRequestFile(
      "https://api.sikemux.test",
      childLink,
      rootId,
      recipientUpload,
      { passcode: "4242", fetchImpl: appFetch },
    );
    expect(new TextDecoder().decode(dlRedline.bytes)).toBe(
      "Encrypted redline bytes",
    );

    // AAD tamper check: swapping sender <-> recipient role or rootRequestId MUST fail decryption!
    expect(
      await cipher.openEntry(
        senderEntryId,
        "recipient" as RequestCipherRole,
        senderPayloadSealed,
      ),
    ).toBeNull();
    const otherCipher = requestCipher(randomRequestId(), linkKey);
    expect(
      await otherCipher.openEntry(senderEntryId, "sender", senderPayloadSealed),
    ).toBeNull();
    // Fetching with wrong #key flags decryptionError cleanly.
    const wrongKeyView = await fetchExternalRequest(
      "https://api.sikemux.test",
      { token: childLink.token, key: randomRequestKey() },
      { passcode: "4242", fetchImpl: appFetch },
    );
    expect(wrongKeyView.decryptionError).toBe(true);
    // Fetching parent token via client surfaces typed 410 request_forwarded error.
    await expect(
      fetchExternalRequest("https://api.sikemux.test", parsedLink, {
        passcode: "4242",
        fetchImpl: appFetch,
      }),
    ).rejects.toSatisfy(
      (err: unknown) =>
        err instanceof ExternalRequestClientError &&
        err.status === 410 &&
        err.code === "request_forwarded",
    );
  });

  it("resolves active chain head in GET /v1/requests/:id/state after forward, enforces strict pageRevision, and caps cumulative sender uploads", async () => {
    const createRes = await asHost(host, "/v1/requests", "POST", {
      title: "State head & hardening check",
      recipientLabel: "Alex",
      pageRevision: "v1.0",
      allowedActions: [
        "approve",
        "request_changes",
        "upload",
        "forward",
        "reply",
      ],
      maxUploads: 5,
    });
    expect(createRes.status).toBe(201);
    const created = await body(createRes, "ExternalRequestCreated");
    const rootId = created.id;

    // P2 #6: Reject prose/PII in pageRevision on create, sender message, and status.
    const badRevCreate = await asHost(host, "/v1/requests", "POST", {
      title: "Bad rev",
      pageRevision: "draft for alice@example.com",
    });
    expect(badRevCreate.status).toBe(400);

    const badRevMsg = await asHost(
      host,
      `/v1/requests/${rootId}/messages`,
      "POST",
      { comment: "hi", pageRevision: "rev with spaces" },
    );
    expect(badRevMsg.status).toBe(400);

    const badRevStatus = await asHost(
      host,
      `/v1/requests/${rootId}/status`,
      "PATCH",
      { state: "working", pageRevision: "secret/path" },
    );
    expect(badRevStatus.status).toBe(400);

    // Forward root -> child.
    const fwdRes = await app.request(`/v1/requests/${created.token}/forward`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        recipientLabel: "Priya",
        actorName: "Alex",
        note: "Passing to Priya",
      }),
    });
    expect(fwdRes.status).toBe(201);
    const forwarded = await body(fwdRes, "ExternalRequestForwardResult");
    const childId = forwarded.childRequestId;

    // Sender updates agent status & pageRevision via rootId (which targets the active child head).
    const statusRes = await asHost(
      host,
      `/v1/requests/${rootId}/status`,
      "PATCH",
      {
        state: "working",
        label: "Applying Priya's feedback",
        pageRevision: "v2-rc1",
      },
    );
    expect(statusRes.status).toBe(200);

    // Child recipient uploads 1 file + approves.
    const fileBytes = Buffer.from("signed approval pdf");
    const respRes = await app.request(
      `/v1/requests/${forwarded.token}/respond`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          action: "approve",
          actorName: "Priya",
          comment: "Approved!",
          uploads: [
            {
              filename: "signed.pdf",
              contentType: "application/pdf",
              contentBase64: fileBytes.toString("base64"),
            },
          ],
        }),
      },
    );
    expect(respRes.status).toBe(200);

    // P1 #5: GET /v1/requests/:rootId/state resolves the active chain head (child),
    // returning live status, agentStatus, pageRevision, delegationChain, uploadCount, and root createdAt.
    const stateRes = await asHost(host, `/v1/requests/${rootId}/state`, "GET");
    expect(stateRes.status).toBe(200);
    const state = await body(stateRes, "ExternalRequestState");
    expect(state.id).toBe(childId);
    expect(state.rootRequestId).toBe(rootId);
    expect(state.parentRequestId).toBe(rootId);
    expect(state.status).toBe("approved");
    expect(state.forwardDepth).toBe(1);
    expect(state.uploadCount).toBe(1);
    expect(state.pageRevision).toBe("v2-rc1");
    expect(state.agentStatus).toMatchObject({
      state: "working",
      label: "Applying Priya's feedback",
    });
    expect(state.delegationChain).toHaveLength(1);
    expect(state.delegationChain[0]?.toLabel).toBe("Priya");
    expect(state.createdAt).toBe(created.createdAt);
    expect(state.responses).toHaveLength(2);
    expect(state.uploads).toHaveLength(1);

    // P2 #10: Enforce cumulative MAX_SENDER_UPLOADS_PER_REQUEST cap cleanly.
    const sample = Buffer.from("x");
    const batchOf5 = () =>
      Array.from({ length: 5 }, (_, idx) => ({
        filename: `s-${idx}.txt`,
        contentType: "text/plain",
        contentBase64: sample.toString("base64"),
      }));
    const rounds = Math.floor(MAX_SENDER_UPLOADS_PER_REQUEST / 5);
    for (let i = 0; i < rounds; i++) {
      const msgRes = await asHost(
        host,
        `/v1/requests/${rootId}/messages`,
        "POST",
        { uploads: batchOf5() },
      );
      expect(msgRes.status).toBe(201);
    }
    const overCapRes = await asHost(
      host,
      `/v1/requests/${rootId}/messages`,
      "POST",
      {
        uploads: [
          {
            filename: "one-too-many.txt",
            contentType: "text/plain",
            contentBase64: sample.toString("base64"),
          },
        ],
      },
    );
    expect(overCapRes.status).toBe(409);
  });
});
