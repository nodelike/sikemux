import { createHash, createHmac, randomBytes } from "node:crypto";
import { mkdtempSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import chunkedVector from "../../protocol/vectors/share-chunked.json" with { type: "json" };
import vector from "../../protocol/vectors/share-viewer.json" with { type: "json" };
import {
  assetChunkCipher,
  chunkCipherRange,
  fromBase64Url,
  toBase64Url,
} from "../../../shared/share/cipher.ts";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { markDeleted } from "../src/account/deletion.ts";
import type { Database } from "../src/db.ts";
import { removeDevice } from "../src/devices/removal.ts";
import { bodySha256 } from "../src/devices/signature.ts";
import {
  MAX_PAGE_ASSET_BYTES,
  MAX_PAGE_ASSET_COUNT,
  MAX_PAGE_BYTES,
  MAX_TOTAL_PAGE_BYTES,
  purgePages,
} from "../src/pages/store.ts";
import { StashFiles } from "../src/stash/files.ts";
import { purgeStash } from "../src/stash/purge.ts";
import { R2Client } from "../src/storage/r2.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  type TestDevice,
} from "./accounts.ts";
import { log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ARJUN = "user_arjun";
const DAY = 86_400_000;

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let dir: string;
let stash: StashFiles;
let host: TestDevice;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  dir = mkdtempSync(join(tmpdir(), "sikemux-pages-"));
  stash = new StashFiles({
    dir,
    key: randomBytes(32),
  });
  app = testApp(database, undefined, { stash });
  host = await registered(app, ARJUN, "host");
});

afterAll(() => drop());

function link() {
  const id = randomBytes(16).toString("base64url");
  const key = randomBytes(32);
  const mac = createHmac("sha256", key)
    .update(`sikemux-share-viewer|v1|${id}`)
    .digest();
  const check = createHash("sha256").update(mac).digest("hex");
  return { id, proof: mac.toString("hex"), check };
}

function asHost(path: string, method: string, init: RequestInit = {}) {
  const body = typeof init.body === "string" ? init.body : "";
  const sha = bodySha256(new TextEncoder().encode(body));
  return app.request(path, {
    ...init,
    method,
    headers: {
      ...(init.headers as Record<string, string>),
      authorization: hostAuthorization(host, method, path, body),
      ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
    },
  });
}

function share(
  page: ReturnType<typeof link>,
  { anyone = true, expires = Date.now() + DAY, sealed = "c2VhbGVk" } = {},
) {
  return asHost(`/v1/pages/${page.id}`, "PUT", {
    body: sealed,
    headers: {
      "content-type": "application/octet-stream",
      "x-page-viewer-check": page.check,
      "x-page-anyone": String(anyone),
      "x-page-expires": String(expires),
    },
  });
}

function view(id: string, proof: string, token?: string) {
  return app.request(`/v1/pages/${id}`, {
    headers: {
      "x-page-proof": proof,
      ...(token ? { authorization: `Bearer ${token}` } : {}),
    },
  });
}

describe("shared pages", () => {
  it("opens only to the proof the link makes, and counts each view", async () => {
    const page = {
      id: vector.share,
      proof: Buffer.from(vector.proof, "base64url").toString("hex"),
      check: vector.check,
    };
    expect((await share(page)).status).toBe(200);

    const opened = await view(page.id, page.proof);
    expect(opened.status).toBe(200);
    expect(await opened.text()).toBe("c2VhbGVk");

    const wrong = await view(page.id, link().proof);
    expect(wrong.status).toBe(404);
    expect((await view(page.id, page.check)).status).toBe(404);
    expect((await view(page.id, "")).status).toBe(404);

    const state = await asHost(`/v1/pages/${page.id}/state`, "GET");
    expect(await state.json()).toMatchObject({ views: 1, ended: false });
  });

  it("keeps nothing from a host removed while it uploads", async () => {
    const page = link();
    const path = `/v1/pages/${page.id}`;
    const text = "c2VhbGVk";
    const sealed = new TextEncoder().encode(text);
    const sha = bodySha256(sealed);
    const response = await app.request(path, {
      method: "PUT",
      body: new ReadableStream(
        {
          async pull(body) {
            await database.db.transaction().execute((trx) =>
              removeDevice(trx, {
                userId: ARJUN,
                key: host.key,
                reason: "removed",
                actor: "system",
              }),
            );
            body.enqueue(sealed);
            body.close();
          },
        },
        { highWaterMark: 0 },
      ),
      duplex: "half",
      headers: {
        authorization: hostAuthorization(host, "PUT", path, text),
        "content-type": "application/octet-stream",
        "x-body-sha256": sha,
        "x-page-viewer-check": page.check,
        "x-page-anyone": "true",
        "x-page-expires": String(Date.now() + DAY),
      },
    } as RequestInit);

    expect(response.status).toBe(401);
    expect((await view(page.id, page.proof)).status).toBe(404);
  });

  it("asks a viewer to sign in when the page is not open to anyone", async () => {
    const page = link();
    await share(page, { anyone: false });
    expect((await view(page.id, page.proof)).status).toBe(401);
    const token = await sessionToken("user_viewer");
    expect((await view(page.id, page.proof, token)).status).toBe(200);
  });

  it("answers the same 404 once the share is stopped or expired", async () => {
    const stopped = link();
    await share(stopped);
    expect((await asHost(`/v1/pages/${stopped.id}`, "DELETE")).status).toBe(
      200,
    );
    const afterStop = await view(stopped.id, stopped.proof);

    const expired = link();
    await share(expired);
    await database.db
      .updateTable("pages")
      .set({ expires_at: new Date(Date.now() - 1000) })
      .where("id", "=", expired.id)
      .execute();
    const afterExpiry = await view(expired.id, expired.proof);

    const never = await view(link().id, stopped.proof);
    expect([afterStop.status, afterExpiry.status, never.status]).toEqual([
      404, 404, 404,
    ]);
    const said = async (response: Response) => {
      const { error } = (await response.json()) as {
        error: { code: string; message: string };
      };
      return [error.code, error.message];
    };
    const neverSaid = await said(never);
    expect(await said(afterStop)).toEqual(neverSaid);
    expect(await said(afterExpiry)).toEqual(neverSaid);

    await purgePages(database.db, null, log);
    const row = await database.db
      .selectFrom("pages")
      .select("stored_as")
      .where("id", "=", expired.id)
      .executeTakeFirstOrThrow();
    expect(row.stored_as).toBeNull();
  });

  it("refuses an expiry past 30 days or already gone", async () => {
    expect(
      (await share(link(), { expires: Date.now() + 31 * DAY })).status,
    ).toBe(400);
    expect((await share(link(), { expires: Date.now() - 1 })).status).toBe(400);
  });

  it("lets a second put replace the page under the same link", async () => {
    const page = link();
    await share(page);
    await share(page, { sealed: "bmV3ZXI" });
    expect(await (await view(page.id, page.proof)).text()).toBe("bmV3ZXI");
  });

  it("refuses a put on a stopped or expired share instead of reviving it", async () => {
    const stopped = link();
    await share(stopped);
    expect((await asHost(`/v1/pages/${stopped.id}`, "DELETE")).status).toBe(
      200,
    );
    expect((await share(stopped, { sealed: "cmV2aXZlZA" })).status).toBe(404);
    expect((await view(stopped.id, stopped.proof)).status).toBe(404);

    const expired = link();
    await share(expired);
    await database.db
      .updateTable("pages")
      .set({ expires_at: new Date(Date.now() - 1000) })
      .where("id", "=", expired.id)
      .execute();
    expect((await share(expired, { sealed: "cmV2aXZlZA" })).status).toBe(404);
    expect((await view(expired.id, expired.proof)).status).toBe(404);
  });

  it("stops shared pages and deletes their stored files when the account is deleted", async () => {
    const page = link();
    expect((await share(page)).status).toBe(200);
    expect(readdirSync(dir).length).toBe(1);

    await markDeleted(
      database.db,
      {
        userId: ARJUN,
        actor: `user:${ARJUN}`,
        via: "web",
        deletedInClerk: false,
      },
      stash,
    );

    expect((await view(page.id, page.proof)).status).toBe(404);
    expect(readdirSync(dir)).toEqual([]);
  });

  it("answers 304 on a matching ETag without counting a view, and 200 on a new version", async () => {
    const page = link();
    expect((await share(page, { sealed: "djE" })).status).toBe(200);

    const first = await view(page.id, page.proof);
    expect(first.status).toBe(200);
    const etag = first.headers.get("etag");
    expect(etag).toBeTruthy();
    if (!etag) throw new Error("expected an ETag");

    const unchanged = await app.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        "if-none-match": etag,
      },
    });
    expect(unchanged.status).toBe(304);
    expect(unchanged.headers.get("etag")).toBe(etag);

    const stateAfter304 = await asHost(`/v1/pages/${page.id}/state`, "GET");
    expect(await stateAfter304.json()).toMatchObject({ views: 1 });

    expect((await share(page, { sealed: "djI" })).status).toBe(200);
    const updated = await app.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        "if-none-match": etag,
      },
    });
    expect(updated.status).toBe(200);
    expect(await updated.text()).toBe("djI");
    expect(updated.headers.get("etag")).not.toBe(etag);

    const stateAfterUpdate = await asHost(`/v1/pages/${page.id}/state`, "GET");
    expect(await stateAfterUpdate.json()).toMatchObject({ views: 2 });
  });
});

interface FakeR2Object {
  body: Uint8Array;
  contentType: string;
  lastModifiedMs: number;
}

function createFakeR2() {
  const objects = new Map<string, FakeR2Object>();
  const bucket = "test-bucket";
  const endpoint = "https://r2.example.test";
  const bucketPrefix = `/${bucket}/`;

  const escapeXml = (s: string) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

  const fakeFetch: typeof fetch = async (input, init) => {
    const rawUrl = typeof input === "string" ? input : input.toString();
    const url = new URL(rawUrl);
    const method = (init?.method ?? "GET").toUpperCase();
    const headers = new Headers(init?.headers);

    if (
      url.pathname === `/${bucket}` &&
      url.searchParams.get("list-type") === "2"
    ) {
      const prefix = url.searchParams.get("prefix") ?? "";
      const items = [...objects.entries()]
        .filter(([key]) => key.startsWith(prefix))
        .map(
          ([key, obj]) =>
            `<Contents><Key>${escapeXml(key)}</Key><LastModified>${new Date(obj.lastModifiedMs).toISOString()}</LastModified></Contents>`,
        )
        .join("");
      return new Response(
        `<ListBucketResult><IsTruncated>false</IsTruncated>${items}</ListBucketResult>`,
        { status: 200, headers: { "content-type": "application/xml" } },
      );
    }

    if (!url.pathname.startsWith(bucketPrefix))
      return new Response("not found", { status: 404 });
    const key = decodeURIComponent(url.pathname.slice(bucketPrefix.length));

    if (method === "PUT") {
      const bytes =
        init?.body instanceof Uint8Array
          ? new Uint8Array(init.body)
          : typeof init?.body === "string"
            ? new TextEncoder().encode(init.body)
            : new Uint8Array(await new Response(init?.body).arrayBuffer());
      const signedHeaders = url.searchParams.get("X-Amz-SignedHeaders") ?? "";
      if (signedHeaders.includes("content-length")) {
        const cl = Number(headers.get("content-length") ?? NaN);
        if (cl !== bytes.byteLength)
          return new Response("length mismatch", { status: 403 });
      }
      objects.set(key, {
        body: bytes,
        contentType: headers.get("content-type") ?? "application/octet-stream",
        lastModifiedMs: Date.now(),
      });
      return new Response(null, { status: 200, headers: { etag: '"ok"' } });
    }
    if (method === "HEAD") {
      const obj = objects.get(key);
      if (!obj) return new Response(null, { status: 404 });
      return new Response(null, {
        status: 200,
        headers: {
          "content-length": String(obj.body.byteLength),
          "content-type": obj.contentType,
          etag: '"ok"',
        },
      });
    }
    if (method === "GET") {
      const obj = objects.get(key);
      if (!obj) return new Response(null, { status: 404 });
      const range = headers.get("range");
      if (range?.startsWith("bytes=")) {
        const [rawStart, rawEnd] = range.slice(6).split("-");
        const start = Number(rawStart);
        const end = Math.min(Number(rawEnd), obj.body.byteLength - 1);
        const slice = obj.body.subarray(start, end + 1);
        return new Response(slice, {
          status: 206,
          headers: {
            "content-length": String(slice.byteLength),
            "content-range": `bytes ${start}-${end}/${obj.body.byteLength}`,
            "content-type": obj.contentType,
          },
        });
      }
      return new Response(obj.body, {
        status: 200,
        headers: {
          "content-length": String(obj.body.byteLength),
          "content-type": obj.contentType,
        },
      });
    }
    if (method === "DELETE") {
      objects.delete(key);
      return new Response(null, { status: 204 });
    }
    return new Response("unsupported", { status: 405 });
  };

  const client = new R2Client(
    {
      endpoint,
      bucket,
      accessKeyId: "AKIAEXAMPLE",
      secretAccessKey: "secret-example-key",
      publicOrigin: null,
    },
    { fetch: fakeFetch },
  );
  return { client, objects, fakeFetch };
}

describe("direct-to-R2 chunked shared pages", () => {
  it("matches the shared chunked-AEAD vector and decrypts random byte ranges", async () => {
    const plain = fromBase64Url(chunkedVector.plainBase64Url);
    const expectedCipher = fromBase64Url(chunkedVector.cipherBase64Url);
    const cipher = assetChunkCipher(
      { id: chunkedVector.share, key: chunkedVector.linkKey },
      chunkedVector.assetId,
    );

    const c0 = await cipher.encryptChunk(0, false, plain.subarray(0, 16));
    const c1 = await cipher.encryptChunk(1, false, plain.subarray(16, 32));
    const c2 = await cipher.encryptChunk(2, true, plain.subarray(32, 40));
    const combined = new Uint8Array(c0.length + c1.length + c2.length);
    combined.set(c0, 0);
    combined.set(c1, c0.length);
    combined.set(c2, c0.length + c1.length);
    expect(toBase64Url(combined)).toBe(chunkedVector.cipherBase64Url);

    for (const [start, end] of [
      [0, 0],
      [7, 25],
      [16, 39],
      [33, 39],
    ] as const) {
      const range = chunkCipherRange(
        plain.byteLength,
        chunkedVector.chunkSize,
        start,
        end,
      );
      expect(range).not.toBeNull();
      if (!range) throw new Error("expected range");
      const decrypted = await cipher.decryptRange(
        plain.byteLength,
        chunkedVector.chunkSize,
        start,
        end,
        expectedCipher.subarray(range.cipherStart, range.cipherEnd + 1),
      );
      expect(decrypted).toEqual(plain.subarray(start, end + 1));
    }

    const tampered = new Uint8Array(expectedCipher);
    tampered[5] = (tampered[5] ?? 0) ^ 1;
    expect(
      await cipher.decryptRange(
        plain.byteLength,
        chunkedVector.chunkSize,
        0,
        15,
        tampered.subarray(0, 32),
      ),
    ).toBeNull();
  });

  it("presigns PUTs, verifies objects on commit, serves asset GETs without counting views, and cleans up R2", async () => {
    const { client: r2, objects, fakeFetch } = createFakeR2();
    const r2Stash = new StashFiles({ r2, key: randomBytes(32) });
    const r2App = testApp(database, undefined, { stash: r2Stash });
    const r2Host = await registered(r2App, "user_media", "host");

    const hostReq = (path: string, method: string, bodyObj?: unknown) => {
      const body = bodyObj !== undefined ? JSON.stringify(bodyObj) : "";
      return r2App.request(path, {
        method,
        ...(body ? { body } : {}),
        headers: {
          authorization: hostAuthorization(r2Host, method, path, body),
          ...(body ? { "content-type": "application/json" } : {}),
        },
      });
    };

    const page = link();
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(1024).fill(7);

    const startRes = await hostReq(`/v1/pages/${page.id}/uploads`, "POST", {
      viewerCheck: page.check,
      anyone: false,
      expiresAt: Date.now() + DAY,
      title: "Ad deck",
      manifestSize: manifestBytes.byteLength,
      assets: [{ id: "a0", size: assetBytes.byteLength }],
    });
    expect(startRes.status).toBe(200);
    const session = (await startRes.json()) as {
      revision: string;
      expiresAt: number;
      manifest: { url: string; contentType: string };
      assets: Array<{ id: string; url: string; contentType: string }>;
    };
    const putUrl = new URL(session.manifest.url);
    expect(putUrl.searchParams.get("X-Amz-SignedHeaders")).toBe(
      "content-length;content-type;host",
    );
    expect(putUrl.searchParams.get("X-Amz-Signature")).toMatch(
      /^[0-9a-f]{64}$/,
    );

    // Commit before uploading must fail.
    expect(
      (
        await hostReq(
          `/v1/pages/${page.id}/uploads/${session.revision}/commit`,
          "POST",
        )
      ).status,
    ).toBe(400);

    // Upload manifest and asset directly to presigned R2 PUT URLs.
    expect(
      (
        await fakeFetch(session.manifest.url, {
          method: "PUT",
          headers: {
            "content-type": session.manifest.contentType,
            "content-length": String(manifestBytes.byteLength),
          },
          body: manifestBytes,
        })
      ).status,
    ).toBe(200);
    const assetTarget = session.assets[0];
    if (!assetTarget) throw new Error("expected asset target");
    expect(
      (
        await fakeFetch(assetTarget.url, {
          method: "PUT",
          headers: {
            "content-type": assetTarget.contentType,
            "content-length": String(assetBytes.byteLength),
          },
          body: assetBytes,
        })
      ).status,
    ).toBe(200);

    const commitRes = await hostReq(
      `/v1/pages/${page.id}/uploads/${session.revision}/commit`,
      "POST",
    );
    expect(commitRes.status).toBe(200);
    expect(objects.has(`pages/${session.revision}`)).toBe(true);
    expect(objects.has(`pages/${session.revision}/a0`)).toBe(true);

    // Asset endpoint enforces auth & proof and does not increment views.
    expect(
      (
        await r2App.request(`/v1/pages/${page.id}/assets/a0`, {
          headers: { "x-page-proof": page.proof },
        })
      ).status,
    ).toBe(401);
    const viewerToken = await sessionToken("user_viewer_r2");
    const assetUrlRes = await r2App.request(`/v1/pages/${page.id}/assets/a0`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${viewerToken}`,
      },
    });
    expect(assetUrlRes.status).toBe(200);
    const assetUrlPayload = (await assetUrlRes.json()) as {
      url: string;
      expiresAt: number;
    };
    const fetchedAsset = await fakeFetch(assetUrlPayload.url, {
      headers: { Range: "bytes=0-127" },
    });
    expect(fetchedAsset.status).toBe(206);
    expect(new Uint8Array(await fetchedAsset.arrayBuffer())).toEqual(
      assetBytes.subarray(0, 128),
    );

    const manifestRes = await r2App.request(`/v1/pages/${page.id}`, {
      headers: {
        accept: "application/vnd.sikemux.page-url+json",
        "x-page-proof": page.proof,
        authorization: `Bearer ${viewerToken}`,
      },
    });
    expect(manifestRes.status).toBe(200);
    const state = (await (
      await hostReq(`/v1/pages/${page.id}/state`, "GET")
    ).json()) as { views: number };
    expect(state.views).toBe(1);

    // Replacing the page deletes the old revision's manifest and assets from R2.
    const rev2Start = await hostReq(`/v1/pages/${page.id}/uploads`, "POST", {
      viewerCheck: page.check,
      anyone: true,
      expiresAt: Date.now() + DAY,
      manifestSize: manifestBytes.byteLength,
      assets: [{ id: "a0", size: assetBytes.byteLength }],
    });
    const session2 = (await rev2Start.json()) as typeof session;
    await fakeFetch(session2.manifest.url, {
      method: "PUT",
      headers: {
        "content-type": session2.manifest.contentType,
        "content-length": String(manifestBytes.byteLength),
      },
      body: manifestBytes,
    });
    const asset2Target = session2.assets[0];
    if (!asset2Target) throw new Error("expected asset target for rev2");
    await fakeFetch(asset2Target.url, {
      method: "PUT",
      headers: {
        "content-type": asset2Target.contentType,
        "content-length": String(assetBytes.byteLength),
      },
      body: assetBytes,
    });
    expect(
      (
        await hostReq(
          `/v1/pages/${page.id}/uploads/${session2.revision}/commit`,
          "POST",
        )
      ).status,
    ).toBe(200);
    expect(objects.has(`pages/${session.revision}`)).toBe(false);
    expect(objects.has(`pages/${session.revision}/a0`)).toBe(false);
    expect(objects.has(`pages/${session2.revision}`)).toBe(true);
    expect(objects.has(`pages/${session2.revision}/a0`)).toBe(true);

    // Stopping the page deletes its R2 manifest and assets.
    expect((await hostReq(`/v1/pages/${page.id}`, "DELETE")).status).toBe(200);
    expect(objects.has(`pages/${session2.revision}`)).toBe(false);
    expect(objects.has(`pages/${session2.revision}/a0`)).toBe(false);

    // Orphaned direct uploads older than grace window are swept, while active uploads survive.
    const orphanRev = randomBytes(16).toString("base64url");
    objects.set(`pages/${orphanRev}`, {
      body: manifestBytes,
      contentType: "text/plain",
      lastModifiedMs: Date.now() - 2 * 60 * 60 * 1000,
    });
    objects.set(`pages/${orphanRev}/a0`, {
      body: assetBytes,
      contentType: "application/octet-stream",
      lastModifiedMs: Date.now() - 2 * 60 * 60 * 1000,
    });

    const activePage = link();
    const activeStart = await hostReq(
      `/v1/pages/${activePage.id}/uploads`,
      "POST",
      {
        viewerCheck: activePage.check,
        anyone: true,
        expiresAt: Date.now() + DAY,
        manifestSize: manifestBytes.byteLength,
        assets: [{ id: "a0", size: assetBytes.byteLength }],
      },
    );
    const activeSession = (await activeStart.json()) as typeof session;
    objects.set(`pages/${activeSession.revision}/a0`, {
      body: assetBytes,
      contentType: "application/octet-stream",
      lastModifiedMs: Date.now() - 2 * 60 * 60 * 1000,
    });

    await purgeStash(database.db, { dir: null, r2 }, log);
    expect(objects.has(`pages/${orphanRev}`)).toBe(false);
    expect(objects.has(`pages/${orphanRev}/a0`)).toBe(false);
    expect(objects.has(`pages/${activeSession.revision}/a0`)).toBe(true);
  });

  it("enforces asset count, per-asset size, total size, and R2 availability bounds", async () => {
    const page = link();
    // Without R2 configured on the default test app, returns 503 direct_upload_unavailable.
    const noR2 = await asHost(`/v1/pages/${page.id}/uploads`, "POST", {
      body: JSON.stringify({
        viewerCheck: page.check,
        anyone: true,
        expiresAt: Date.now() + DAY,
        manifestSize: 64,
        assets: [{ id: "a0", size: 64 }],
      }),
      headers: { "content-type": "application/json" },
    });
    expect(noR2.status).toBe(503);
    expect(await noR2.json()).toMatchObject({
      error: { code: "unavailable" },
    });

    const { client: r2 } = createFakeR2();
    const r2Stash = new StashFiles({ r2, key: randomBytes(32) });
    const r2App = testApp(database, undefined, { stash: r2Stash });
    const r2Host = await registered(r2App, "user_bounds", "host");
    const start = (payload: unknown) => {
      const body = JSON.stringify(payload);
      const path = `/v1/pages/${page.id}/uploads`;
      return r2App.request(path, {
        method: "POST",
        body,
        headers: {
          "content-type": "application/json",
          authorization: hostAuthorization(r2Host, "POST", path, body),
        },
      });
    };

    const base = {
      viewerCheck: page.check,
      anyone: true,
      expiresAt: Date.now() + DAY,
    };
    expect(
      (await start({ ...base, manifestSize: MAX_PAGE_BYTES + 1, assets: [] }))
        .status,
    ).toBe(413);
    expect(
      (
        await start({
          ...base,
          manifestSize: 64,
          assets: [{ id: "a0", size: MAX_PAGE_ASSET_BYTES + 1 }],
        })
      ).status,
    ).toBe(413);
    expect(
      (
        await start({
          ...base,
          manifestSize: 64,
          assets: Array.from({ length: MAX_PAGE_ASSET_COUNT + 1 }, (_, i) => ({
            id: `a${i}`,
            size: 32,
          })),
        })
      ).status,
    ).toBe(413);
    expect(
      (
        await start({
          ...base,
          manifestSize: 64,
          assets: [
            { id: "a0", size: MAX_PAGE_ASSET_BYTES },
            { id: "a1", size: MAX_PAGE_ASSET_BYTES },
            {
              id: "a2",
              size: MAX_TOTAL_PAGE_BYTES - 2 * MAX_PAGE_ASSET_BYTES + 1,
            },
          ],
        })
      ).status,
    ).toBe(413);
    expect(
      (
        await start({
          ...base,
          manifestSize: 64,
          assets: [{ id: "../escape", size: 32 }],
        })
      ).status,
    ).toBe(400);
  });
});
