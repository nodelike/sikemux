import { createHash, createHmac, randomBytes } from "node:crypto";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { purgeTakenSignatures, SignatureReplayStore } from "../src/auth.ts";
import type { Database } from "../src/db.ts";
import { bodySha256 } from "../src/devices/signature.ts";
import { StashFiles } from "../src/stash/files.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import { body, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const USER = "user_vapt_phase3";

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
});

afterAll(() => drop());

function pageLink() {
  const id = randomBytes(16).toString("base64url");
  const key = randomBytes(32);
  const mac = createHmac("sha256", key)
    .update(`sikemux-share-viewer|v1|${id}`)
    .digest();
  const check = createHash("sha256").update(mac).digest("hex");
  return { id, proof: mac.toString("hex"), check };
}

describe("multi-pod HA replay cache", () => {
  it("rejects a replayed signed request across two independent app instances sharing Postgres", async () => {
    const podA = testApp(database);
    const podB = testApp(database);
    const host = await registered(podA, USER, "host");

    const path = "/v1/devices/challenge";
    const authorization = hostAuthorization(host, "POST", path);

    const first = await podA.request(path, {
      method: "POST",
      headers: { authorization },
    });
    expect(first.status).toBe(200);

    const replay = await podB.request(path, {
      method: "POST",
      headers: { authorization },
    });
    expect(replay.status).toBe(401);
    const err = await body(replay, "ApiError");
    expect(err.error.code).toBe("unauthorized");
    expect(err.error.message).toBe("This signed request was already made.");
  });

  it("allows only one winner under concurrent replays and purges expired rows", async () => {
    const storeA = new SignatureReplayStore(database.db);
    const storeB = new SignatureReplayStore(database.db);
    const sig = randomBytes(64).toString("hex");
    const future = Date.now() + 60_000;

    const results = await Promise.allSettled([
      storeA.take(sig, future),
      storeB.take(sig, future),
    ]);
    expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
    expect(results.filter((r) => r.status === "rejected")).toHaveLength(1);

    const expiredSig = randomBytes(64).toString("hex");
    await database.db
      .insertInto("auth_taken_signatures")
      .values({
        signature: expiredSig,
        expires_at: new Date(Date.now() - 120_000),
      })
      .execute();

    const removed = await purgeTakenSignatures(database.db, log);
    expect(removed).toBe(1);

    const remaining = await database.db
      .selectFrom("auth_taken_signatures")
      .select("signature")
      .execute();
    expect(remaining.map((r) => r.signature)).toEqual([sig]);
  });
});

describe("STASH_PREVIEW_ENABLED=false", () => {
  it("suppresses storing and returning plaintext previews in stash_items", async () => {
    const app = testApp(database, undefined, { stashPreviewEnabled: false });
    await registered(app, USER, "host");
    const token = await sessionToken(USER);

    const addedLink = await app.request("/v1/stash", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        kind: "link",
        url: "https://example.com/secret-doc",
      }),
    });
    expect(addedLink.status).toBe(201);
    const created = await body(addedLink, "StashItem");
    expect(created.preview).toBeNull();

    const addedText = await app.request("/v1/stash", {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        kind: "text",
        text: "Review https://example.com/internal-spec",
      }),
    });
    expect(addedText.status).toBe(201);
    const createdText = await body(addedText, "StashItem");
    expect(createdText.preview).toBeNull();
    expect(createdText.links).toEqual([
      { url: "https://example.com/internal-spec", preview: null },
    ]);

    const storedRows = await database.db
      .selectFrom("stash_items")
      .select(["id", "preview", "links"])
      .where("user_id", "=", USER)
      .execute();
    expect(storedRows).toHaveLength(2);
    for (const row of storedRows) {
      expect(row.preview).toBeNull();
      if (row.links) {
        for (const link of row.links) expect(link.preview).toBeNull();
      }
    }

    // Even if a pre-existing row has plaintext preview metadata in Postgres, responses strip it.
    await database.db
      .updateTable("stash_items")
      .set({
        preview: JSON.stringify({ title: "Pre-existing secret title" }),
      })
      .where("id", "=", created.id)
      .execute();
    await database.db
      .updateTable("stash_items")
      .set({
        links: JSON.stringify([
          {
            url: "https://example.com/internal-spec",
            preview: { title: "Pre-existing link title" },
          },
        ]),
      })
      .where("id", "=", createdText.id)
      .execute();

    const fetched = await app.request(`/v1/stash/${created.id}`, {
      headers: { authorization: `Bearer ${token}` },
    });
    expect(fetched.status).toBe(200);
    expect((await body(fetched, "StashItem")).preview).toBeNull();

    const listed = await app.request("/v1/stash", {
      headers: { authorization: `Bearer ${token}` },
    });
    expect(listed.status).toBe(200);
    const list = await body(listed, "StashList");
    for (const item of list.items) {
      expect(item.preview).toBeNull();
      for (const link of item.links ?? []) expect(link.preview).toBeNull();
    }

    const updated = await app.request(`/v1/stash/${created.id}`, {
      method: "PATCH",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({ note: "kept" }),
    });
    expect(updated.status).toBe(200);
    expect((await body(updated, "StashItem")).preview).toBeNull();
  });
});

describe("FEATURE_STASH=false and FEATURE_HOOKS=false", () => {
  it("disables stash routes cleanly and prevents stash_items writes", async () => {
    const app = testApp(database, undefined, { featureStash: false });
    await registered(app, USER, "host");
    const token = await sessionToken(USER);
    const headers = {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
    };

    const requests: [string, RequestInit][] = [
      [
        "/v1/stash",
        {
          method: "POST",
          headers,
          body: JSON.stringify({ kind: "text", text: "should not save" }),
        },
      ],
      ["/v1/stash", { method: "GET", headers }],
      [
        "/v1/stash/seen",
        {
          method: "PUT",
          headers,
          body: JSON.stringify({ at: new Date().toISOString() }),
        },
      ],
      ["/v1/stash/aaaaaaaaaaaaaaaaaaaaaa", { method: "GET", headers }],
      [
        "/v1/stash/aaaaaaaaaaaaaaaaaaaaaa",
        {
          method: "PATCH",
          headers,
          body: JSON.stringify({ note: "x" }),
        },
      ],
      ["/v1/stash/aaaaaaaaaaaaaaaaaaaaaa", { method: "DELETE", headers }],
    ];

    for (const [path, init] of requests) {
      const response = await app.request(path, init);
      expect(response.status).toBe(503);
      const err = await body(response, "ApiError");
      expect(err.error.code).toBe("unavailable");
    }

    const rows = await database.db
      .selectFrom("stash_items")
      .select("id")
      .execute();
    expect(rows).toEqual([]);
  });

  it("disables webhook management and delivery routes and prevents hook_deliveries writes", async () => {
    const enabledApp = testApp(database);
    const host: TestDevice = await registered(enabledApp, USER, "host");
    const hookToken = randomBytes(32).toString("hex");

    // Seed an existing hook while enabled so we verify delivery writes are blocked once disabled.
    const hookAddBody = JSON.stringify({ token: hookToken });
    const created = await enabledApp.request("/v1/hooks", {
      method: "POST",
      headers: {
        authorization: hostAuthorization(
          host,
          "POST",
          "/v1/hooks",
          hookAddBody,
        ),
        "content-type": "application/json",
      },
      body: hookAddBody,
    });
    expect(created.status).toBe(201);
    const hook = await body(created, "Hook");

    const disabledApp = testApp(database, undefined, { featureHooks: false });

    const createBlocked = await disabledApp.request("/v1/hooks", {
      method: "POST",
      headers: {
        authorization: hostAuthorization(
          host,
          "POST",
          "/v1/hooks",
          hookAddBody,
        ),
        "content-type": "application/json",
      },
      body: hookAddBody,
    });
    expect(createBlocked.status).toBe(503);
    expect((await body(createBlocked, "ApiError")).error.code).toBe(
      "unavailable",
    );

    const deleteBlocked = await disabledApp.request(`/v1/hooks/${hook.id}`, {
      method: "DELETE",
      headers: {
        authorization: hostAuthorization(
          host,
          "DELETE",
          `/v1/hooks/${hook.id}`,
        ),
      },
    });
    expect(deleteBlocked.status).toBe(503);
    expect((await body(deleteBlocked, "ApiError")).error.code).toBe(
      "unavailable",
    );

    for (const method of ["POST", "PUT", "PATCH"] as const) {
      const receiveBlocked = await disabledApp.request(
        `/v1/hooks/${hook.id}/${hookToken}`,
        {
          method,
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ event: "push" }),
        },
      );
      expect(receiveBlocked.status).toBe(503);
      expect((await body(receiveBlocked, "ApiError")).error.code).toBe(
        "unavailable",
      );
    }

    const deliveries = await database.db
      .selectFrom("hook_deliveries")
      .select("id")
      .execute();
    expect(deliveries).toEqual([]);
  });
});

describe("PAGE_PREVIEW_ENABLED=false", () => {
  it("redacts pages.title, shared_by, and kind while keeping E2EE shares working", async () => {
    const dir = mkdtempSync(join(tmpdir(), "sikemux-vapt-pages-"));
    const stash = new StashFiles({ dir, key: randomBytes(32) });
    const app = testApp(database, undefined, {
      stash,
      pagePreviewEnabled: false,
    });
    const host = await registered(app, USER, "host");
    const page = pageLink();
    const sealed = "c2VhbGVk";
    const path = `/v1/pages/${page.id}`;

    const put = await app.request(path, {
      method: "PUT",
      body: sealed,
      headers: {
        authorization: hostAuthorization(host, "PUT", path, sealed),
        "content-type": "application/octet-stream",
        "x-body-sha256": bodySha256(new TextEncoder().encode(sealed)),
        "x-page-viewer-check": page.check,
        "x-page-title": encodeURIComponent("Confidential Q4 Forecast"),
        "x-page-shared-by": encodeURIComponent("Arjun"),
        "x-page-kind": encodeURIComponent("Report"),
      },
    });
    expect(put.status).toBe(200);

    const row = await database.db
      .selectFrom("pages")
      .select(["title", "shared_by", "kind"])
      .where("id", "=", page.id)
      .executeTakeFirstOrThrow();
    expect(row).toEqual({ title: null, shared_by: null, kind: null });

    const opened = await app.request(path, {
      headers: { "x-page-proof": page.proof },
    });
    expect(opened.status).toBe(200);
    expect(await opened.text()).toBe(sealed);

    const preview = await app.request(`/internal/shared-pages/${page.id}`);
    expect(preview.status).toBe(404);
  });
});
