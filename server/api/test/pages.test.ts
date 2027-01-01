import { createHash, createHmac, randomBytes, randomUUID } from "node:crypto";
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
import type { PagePublishPhase, ServerExtension } from "../src/extension.ts";
import { removeDevice } from "../src/devices/removal.ts";
import { bodySha256 } from "../src/devices/signature.ts";
import {
  MAX_PAGE_ASSET_BYTES,
  MAX_PAGE_ASSET_COUNT,
  MAX_PAGE_BYTES,
  MAX_TOTAL_PAGE_BYTES,
  purgePages,
  updatePageAccess,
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
import { APP_ORIGIN, log, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

const ARJUN = "user_arjun";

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

function share(page: ReturnType<typeof link>, { sealed = "c2VhbGVk" } = {}) {
  return asHost(`/v1/pages/${page.id}`, "PUT", {
    body: sealed,
    headers: {
      "content-type": "application/octet-stream",
      "x-page-viewer-check": page.check,
    },
  });
}

function view(id: string, proof: string) {
  return app.request(`/v1/pages/${id}`, {
    headers: {
      "x-page-proof": proof,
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
      },
    } as RequestInit);

    expect(response.status).toBe(401);
    expect((await view(page.id, page.proof)).status).toBe(404);
  });

  it("answers the same 404 once the share is stopped and keeps live shares across purge", async () => {
    const stopped = link();
    await share(stopped);
    expect((await asHost(`/v1/pages/${stopped.id}`, "DELETE")).status).toBe(
      200,
    );
    const afterStop = await view(stopped.id, stopped.proof);

    const live = link();
    await share(live);
    await purgePages(database.db, log);
    expect((await view(live.id, live.proof)).status).toBe(200);

    const never = await view(link().id, stopped.proof);
    expect([afterStop.status, never.status]).toEqual([404, 404]);
    const said = async (response: Response) => {
      const { error } = (await response.json()) as {
        error: { code: string; message: string };
      };
      return [error.code, error.message];
    };
    expect(await said(afterStop)).toEqual(await said(never));
  });

  it("lets a second put replace the page under the same link", async () => {
    const page = link();
    await share(page);
    await share(page, { sealed: "bmV3ZXI" });
    expect(await (await view(page.id, page.proof)).text()).toBe("bmV3ZXI");
  });

  it("refuses a put on a stopped share instead of reviving it", async () => {
    const stopped = link();
    await share(stopped);
    expect((await asHost(`/v1/pages/${stopped.id}`, "DELETE")).status).toBe(
      200,
    );
    expect((await share(stopped, { sealed: "cmV2aXZlZA" })).status).toBe(404);
    expect((await view(stopped.id, stopped.proof)).status).toBe(404);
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
  cacheControl?: string | null;
  sse?: string | null;
  kmsKeyId?: string | null;
}

function createFakeR2(
  options: {
    endpoint?: string;
    region?: string;
    kmsKeyId?: string | null;
    directBrowserReads?: boolean;
  } = {},
) {
  const objects = new Map<string, FakeR2Object>();
  const bucket = "test-bucket";
  const endpoint = options.endpoint ?? "https://r2.example.test";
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
        cacheControl: headers.get("cache-control"),
        sse: headers.get("x-amz-server-side-encryption"),
        kmsKeyId: headers.get("x-amz-server-side-encryption-aws-kms-key-id"),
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
        const end =
          rawEnd !== undefined && rawEnd !== ""
            ? Math.min(Number(rawEnd), obj.body.byteLength - 1)
            : obj.body.byteLength - 1;
        if (start >= obj.body.byteLength || start > end) {
          return new Response(null, {
            status: 416,
            headers: {
              "content-range": `bytes */${obj.body.byteLength}`,
            },
          });
        }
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
      ...(options.region ? { region: options.region } : {}),
      accessKeyId: "AKIAEXAMPLE",
      secretAccessKey: "secret-example-key",
      publicOrigin: null,
      ...(options.kmsKeyId !== undefined ? { kmsKeyId: options.kmsKeyId } : {}),
      ...(options.directBrowserReads !== undefined
        ? { directBrowserReads: options.directBrowserReads }
        : {}),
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

    // Asset endpoint enforces proof without requiring sign-in and does not increment views.
    expect(
      (
        await r2App.request(`/v1/pages/${page.id}/assets/a0`, {
          headers: { "x-page-proof": link().proof },
        })
      ).status,
    ).toBe(404);
    const assetUrlRes = await r2App.request(`/v1/pages/${page.id}/assets/a0`, {
      headers: {
        "x-page-proof": page.proof,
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

  it("serves S3-backed shared pages without STASH_KEY or FEATURE_STASH and proxies reads to avoid S3 CORS", async () => {
    const kmsKeyId = "arn:aws:kms:ap-south-1:123456789012:key/swishx-key";
    const {
      client: s3,
      objects,
      fakeFetch,
    } = createFakeR2({
      endpoint: "https://s3.ap-south-1.amazonaws.com",
      region: "ap-south-1",
      kmsKeyId,
    });
    expect(s3.directBrowserReads).toBe(false);

    const s3Stash = new StashFiles({ r2: s3 });
    expect(s3Stash.hasKey).toBe(false);
    expect(s3Stash.hasDirectBrowserReads).toBe(false);

    const s3App = testApp(database, undefined, {
      stash: s3Stash,
      featureStash: false,
    });
    const s3Host = await registered(s3App, "user_swishx", "host");

    const hostReq = (path: string, method: string, init: RequestInit = {}) => {
      const body = typeof init.body === "string" ? init.body : "";
      const sha = bodySha256(new TextEncoder().encode(body));
      return s3App.request(path, {
        ...init,
        method,
        headers: {
          ...(init.headers as Record<string, string>),
          authorization: hostAuthorization(s3Host, method, path, body),
          ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
        },
      });
    };

    // 1. Inline PUT /v1/pages/:id succeeds without STASH_KEY and writes with SSE-KMS.
    const inlinePage = link();
    const putRes = await hostReq(`/v1/pages/${inlinePage.id}`, "PUT", {
      body: "c2VhbGVkLWlubGluZQ",
      headers: {
        "content-type": "application/octet-stream",
        "x-page-viewer-check": inlinePage.check,
      },
    });
    expect(putRes.status).toBe(200);
    const storedInline = [...objects.values()][0];
    expect(storedInline?.sse).toBe("aws:kms");
    expect(storedInline?.kmsKeyId).toBe(kmsKeyId);

    // Browser GET streams directly from the API (no cross-origin S3 redirect or URL JSON).
    const inlineGet = await s3App.request(`/v1/pages/${inlinePage.id}`, {
      headers: {
        accept: "application/vnd.sikemux.page-url+json, text/plain",
        "x-page-proof": inlinePage.proof,
      },
    });
    expect(inlineGet.status).toBe(200);
    expect(inlineGet.headers.get("content-type")).toBe(
      "text/plain; charset=utf-8",
    );
    expect(await inlineGet.text()).toBe("c2VhbGVkLWlubGluZQ");
    const etag = inlineGet.headers.get("etag");
    expect(etag).toBeTruthy();

    const notModified = await s3App.request(`/v1/pages/${inlinePage.id}`, {
      headers: {
        "x-page-proof": inlinePage.proof,
        "if-none-match": etag ?? "",
      },
    });
    expect(notModified.status).toBe(304);

    // 2. Chunked v2/v3 upload + API-proxied ranged asset reads work without S3 CORS.
    const chunkedPage = link();
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLXYzLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(512);
    for (let i = 0; i < assetBytes.length; i += 1) assetBytes[i] = i & 0xff;

    const startRes = await hostReq(
      `/v1/pages/${chunkedPage.id}/uploads`,
      "POST",
      {
        body: JSON.stringify({
          viewerCheck: chunkedPage.check,
          manifestSize: manifestBytes.byteLength,
          assets: [{ id: "a0", size: assetBytes.byteLength }],
        }),
        headers: { "content-type": "application/json" },
      },
    );
    expect(startRes.status).toBe(200);
    const session = (await startRes.json()) as {
      revision: string;
      manifest: { url: string; contentType: string };
      assets: Array<{ id: string; url: string; contentType: string }>;
    };
    const assetTarget = session.assets[0];
    if (!assetTarget) throw new Error("expected asset target");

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
    expect(
      (
        await hostReq(
          `/v1/pages/${chunkedPage.id}/uploads/${session.revision}/commit`,
          "POST",
        )
      ).status,
    ).toBe(200);

    const manifestGet = await s3App.request(`/v1/pages/${chunkedPage.id}`, {
      headers: {
        accept: "application/vnd.sikemux.page-url+json, text/plain",
        "x-page-proof": chunkedPage.proof,
      },
    });
    expect(manifestGet.status).toBe(200);
    expect(await manifestGet.text()).toBe("c2VhbGVkLXYzLW1hbmlmZXN0");

    const assetUrlRes = await s3App.request(
      `/v1/pages/${chunkedPage.id}/assets/a0`,
      { headers: { "x-page-proof": chunkedPage.proof } },
    );
    expect(assetUrlRes.status).toBe(200);
    const { url: proxyUrl } = (await assetUrlRes.json()) as {
      url: string;
      expiresAt: number;
    };
    const parsedProxyUrl = new URL(proxyUrl);
    expect(parsedProxyUrl.origin).toBe("https://api.sikemux.com");
    expect(parsedProxyUrl.pathname).toBe(
      `/v1/pages/${chunkedPage.id}/assets/a0`,
    );
    expect(parsedProxyUrl.searchParams.get("download")).toBeTruthy();

    // CORS preflight allows Range header and exposes Content-Range / Accept-Ranges.
    const preflight = await s3App.request(
      `${parsedProxyUrl.pathname}${parsedProxyUrl.search}`,
      {
        method: "OPTIONS",
        headers: {
          origin: APP_ORIGIN,
          "access-control-request-method": "GET",
          "access-control-request-headers": "range",
        },
      },
    );
    expect(preflight.status).toBe(204);
    expect(
      preflight.headers.get("access-control-allow-headers")?.toLowerCase(),
    ).toContain("range");

    // Range GET on the API-proxied asset URL streams 206 bytes with Content-Range.
    const rangedRes = await s3App.request(
      `${parsedProxyUrl.pathname}${parsedProxyUrl.search}`,
      {
        headers: {
          origin: APP_ORIGIN,
          range: "bytes=32-95",
        },
      },
    );
    expect(rangedRes.status).toBe(206);
    expect(rangedRes.headers.get("content-range")).toBe("bytes 32-95/512");
    expect(rangedRes.headers.get("accept-ranges")).toBe("bytes");
    expect(
      rangedRes.headers.get("access-control-expose-headers")?.toLowerCase(),
    ).toContain("content-range");
    expect(new Uint8Array(await rangedRes.arrayBuffer())).toEqual(
      assetBytes.subarray(32, 96),
    );

    // Invalid token returns 403 so ChunkedAssetLoader knows to refresh.
    const badTokenRes = await s3App.request(
      `/v1/pages/${chunkedPage.id}/assets/a0?download=tampered.1.token`,
    );
    expect(badTokenRes.status).toBe(403);

    // Asset reads do not inflate the page view count.
    const stateRes = await hostReq(`/v1/pages/${chunkedPage.id}/state`, "GET");
    expect(await stateRes.json()).toMatchObject({ views: 1, ended: false });

    // Stopping the share invalidates previously minted download URLs immediately.
    expect(
      (await hostReq(`/v1/pages/${chunkedPage.id}`, "DELETE")).status,
    ).toBe(200);
    const afterStopRes = await s3App.request(
      `${parsedProxyUrl.pathname}${parsedProxyUrl.search}`,
    );
    expect(afterStopRes.status).toBe(404);

    // 3. Server-encrypted routes remain gated when STASH_KEY is absent or FEATURE_STASH=false.
    const stashDisabled = await hostReq("/v1/stash", "GET");
    expect(stashDisabled.status).toBe(503);

    const noKeyStashApp = testApp(database, undefined, {
      stash: s3Stash,
      featureStash: true,
    });
    const noKeyHost = await registered(noKeyStashApp, "user_nokey", "host");
    const uploadBody = "hello";
    const uploadSha = bodySha256(new TextEncoder().encode(uploadBody));
    const stashUploadUnavailable = await noKeyStashApp.request("/v1/stash", {
      method: "POST",
      body: uploadBody,
      headers: {
        authorization: hostAuthorization(
          noKeyHost,
          "POST",
          "/v1/stash",
          uploadBody,
        ),
        "content-type": "application/octet-stream",
        "x-body-sha256": uploadSha,
        "x-stash-name": "note.txt",
        "x-stash-mime": "text/plain",
      },
    });
    expect(stashUploadUnavailable.status).toBe(503);
  });
});

async function seedOrg(
  db: Database["db"],
  orgId: string,
  name: string,
  members: Array<{
    userId: string;
    role: "owner" | "admin" | "user";
  }>,
) {
  for (const m of members) {
    await db
      .insertInto("users")
      .values({ id: m.userId })
      .onConflict((oc) => oc.column("id").doNothing())
      .execute();
  }
  await db
    .insertInto("orgs")
    .values({
      id: orgId,
      name,
      created_by: members[0]?.userId ?? ARJUN,
    })
    .execute();
  for (const m of members) {
    await db
      .insertInto("org_users")
      .values({
        org_id: orgId,
        user_id: m.userId,
        role: m.role,
        invited_by: null,
        owns: [],
      })
      .execute();
  }
}

describe("org-only shared pages, proof-first gate, 3-layer OG stripping & PageAccessExtension", () => {
  const MEMBER = "user_member";
  const ADMIN = "user_admin";
  const OUTSIDER = "user_outsider";

  it("enforces proof-first auth gate, live membership check, instant revocation, and 120s R2 presign TTL", async () => {
    const ORG_ID = randomUUID();
    await seedOrg(database.db, ORG_ID, "Acme Corp", [
      { userId: ARJUN, role: "user" },
      { userId: MEMBER, role: "user" },
    ]);

    const { client: r2, fakeFetch } = createFakeR2();
    const r2Stash = new StashFiles({ r2, key: randomBytes(32) });
    const orgApp = testApp(database, undefined, { stash: r2Stash });
    const orgHost = await registered(orgApp, ARJUN, "host");

    const hostReq = (
      path: string,
      method: string,
      payload?: unknown,
      extraHeaders: Record<string, string> = {},
    ) => {
      const bodyStr =
        payload === undefined
          ? ""
          : typeof payload === "string"
            ? payload
            : JSON.stringify(payload);
      const sha = bodySha256(new TextEncoder().encode(bodyStr));
      return orgApp.request(path, {
        method,
        ...(bodyStr ? { body: bodyStr } : {}),
        headers: {
          ...(payload !== undefined && typeof payload !== "string"
            ? { "content-type": "application/json" }
            : {}),
          ...extraHeaders,
          authorization: hostAuthorization(orgHost, method, path, bodyStr),
          ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
        },
      });
    };

    const page = link();
    const putRes = await hostReq(
      `/v1/pages/${page.id}`,
      "PUT",
      "c2VhbGVkLW9yZw",
      {
        "content-type": "application/octet-stream",
        "x-page-viewer-check": page.check,
        "x-page-access": "org",
        "x-page-org-id": ORG_ID,
      },
    );
    expect(putRes.status).toBe(200);
    expect(await putRes.json()).toMatchObject({
      accessLevel: "org",
      orgId: ORG_ID,
    });

    // 1. Missing or wrong X-Page-Proof returns identical 404 (zero existence / org oracle).
    const noProof = await orgApp.request(`/v1/pages/${page.id}`);
    const wrongProof = await orgApp.request(`/v1/pages/${page.id}`, {
      headers: { "x-page-proof": link().proof },
    });
    const nonexistent = await orgApp.request(`/v1/pages/${link().id}`, {
      headers: { "x-page-proof": link().proof },
    });
    expect([noProof.status, wrongProof.status, nonexistent.status]).toEqual([
      404, 404, 404,
    ]);
    const noProofJson = (await noProof.json()) as {
      error: { code: string; message: string; org?: unknown };
    };
    const nonexistentJson = (await nonexistent.json()) as {
      error: { code: string; message: string; org?: unknown };
    };
    expect(noProofJson.error.org).toBeUndefined();
    expect(JSON.stringify(noProofJson)).not.toContain("Acme Corp");
    expect(JSON.stringify(noProofJson)).not.toContain(ORG_ID);
    expect([noProofJson.error.code, noProofJson.error.message]).toEqual([
      nonexistentJson.error.code,
      nonexistentJson.error.message,
    ]);

    // 2. Valid proof without auth returns 401 org_sign_in_required with safe org branding & private headers.
    const unauth = await orgApp.request(`/v1/pages/${page.id}`, {
      headers: { "x-page-proof": page.proof },
    });
    expect(unauth.status).toBe(401);
    expect(unauth.headers.get("cache-control")).toBe("private, no-store");
    expect(unauth.headers.get("referrer-policy")).toBe("no-referrer");
    expect(unauth.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(await unauth.json()).toMatchObject({
      error: {
        code: "org_sign_in_required",
        org: { id: ORG_ID, name: "Acme Corp" },
      },
    });

    // 3. Valid proof + outsider Bearer returns 403 org_access_denied.
    const outsiderToken = await sessionToken(OUTSIDER);
    const outsiderRes = await orgApp.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${outsiderToken}`,
      },
    });
    expect(outsiderRes.status).toBe(403);
    expect(await outsiderRes.json()).toMatchObject({
      error: {
        code: "org_access_denied",
        org: { id: ORG_ID, name: "Acme Corp" },
      },
    });

    // 4. Active org member gets 302 redirect to a short-lived (120s) presigned R2 URL + ETag.
    const memberToken = await sessionToken(MEMBER);
    const memberRes = await orgApp.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${memberToken}`,
      },
    });
    expect(memberRes.status).toBe(302);
    expect(memberRes.headers.get("cache-control")).toBe("private, no-store");
    expect(memberRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(memberRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    const etag = memberRes.headers.get("etag");
    expect(etag).toBeTruthy();
    const redirectUrl = memberRes.headers.get("location");
    expect(redirectUrl).toBeTruthy();
    expect(new URL(redirectUrl ?? "").searchParams.get("X-Amz-Expires")).toBe(
      "120",
    );
    const fetched = await fakeFetch(redirectUrl ?? "");
    expect(fetched.status).toBe(200);
    expect(await fetched.text()).toBe("c2VhbGVkLW9yZw");

    // 5. Instant revocation: removing member from org_users denies immediately with 403 (NOT 304)
    //    even while presenting the still-valid JWT and cached ETag.
    await database.db
      .deleteFrom("org_users")
      .where("org_id", "=", ORG_ID)
      .where("user_id", "=", MEMBER)
      .execute();

    const revokedRes = await orgApp.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${memberToken}`,
        ...(etag ? { "if-none-match": etag } : {}),
      },
    });
    expect(revokedRes.status).toBe(403);
    expect(await revokedRes.json()).toMatchObject({
      error: { code: "org_access_denied" },
    });

    // 6. Chunked R2 org-only page: proof-first gate on /assets/:assetId + 120s presign TTL.
    const r2Page = link();
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(256).fill(3);
    const startRes = await hostReq(`/v1/pages/${r2Page.id}/uploads`, "POST", {
      viewerCheck: r2Page.check,
      accessLevel: "org",
      orgId: ORG_ID,
      title: "Secret R2 Title",
      sharedBy: "Arjun",
      kind: "Report",
      manifestSize: manifestBytes.byteLength,
      assets: [{ id: "a0", size: assetBytes.byteLength }],
    });
    expect(startRes.status).toBe(200);
    const uploadSession = (await startRes.json()) as {
      revision: string;
      manifest: { url: string; contentType: string };
      assets: Array<{ id: string; url: string; contentType: string }>;
    };
    await fakeFetch(uploadSession.manifest.url, {
      method: "PUT",
      headers: {
        "content-type": uploadSession.manifest.contentType,
        "content-length": String(manifestBytes.byteLength),
      },
      body: manifestBytes,
    });
    const assetTarget = uploadSession.assets[0];
    if (!assetTarget) throw new Error("expected asset target");
    await fakeFetch(assetTarget.url, {
      method: "PUT",
      headers: {
        "content-type": assetTarget.contentType,
        "content-length": String(assetBytes.byteLength),
      },
      body: assetBytes,
    });
    expect(
      (
        await hostReq(
          `/v1/pages/${r2Page.id}/uploads/${uploadSession.revision}/commit`,
          "POST",
        )
      ).status,
    ).toBe(200);

    // Asset endpoint: wrong proof -> 404; valid proof without auth -> 401; active member -> 200 with 120s TTL.
    expect(
      (
        await orgApp.request(`/v1/pages/${r2Page.id}/assets/a0`, {
          headers: { "x-page-proof": link().proof },
        })
      ).status,
    ).toBe(404);
    expect(
      (
        await orgApp.request(`/v1/pages/${r2Page.id}/assets/a0`, {
          headers: { "x-page-proof": r2Page.proof },
        })
      ).status,
    ).toBe(401);

    const arjunToken = await sessionToken(ARJUN);
    const assetRes = await orgApp.request(`/v1/pages/${r2Page.id}/assets/a0`, {
      headers: {
        "x-page-proof": r2Page.proof,
        authorization: `Bearer ${arjunToken}`,
      },
    });
    expect(assetRes.status).toBe(200);
    expect(assetRes.headers.get("cache-control")).toBe("private, no-store");
    const assetJson = (await assetRes.json()) as { url: string };
    expect(new URL(assetJson.url).searchParams.get("X-Amz-Expires")).toBe(
      "120",
    );

    const manifestUrlRes = await orgApp.request(`/v1/pages/${r2Page.id}`, {
      headers: {
        accept: "application/vnd.sikemux.page-url+json",
        "x-page-proof": r2Page.proof,
        authorization: `Bearer ${arjunToken}`,
      },
    });
    expect(manifestUrlRes.status).toBe(200);
    const manifestJson = (await manifestUrlRes.json()) as { url: string };
    expect(new URL(manifestJson.url).searchParams.get("X-Amz-Expires")).toBe(
      "120",
    );

    // Upload metadata stripped on org R2 page.
    const r2Row = await database.db
      .selectFrom("pages")
      .select(["title", "shared_by", "kind", "access_level"])
      .where("id", "=", r2Page.id)
      .executeTakeFirstOrThrow();
    expect(r2Row).toEqual({
      title: null,
      shared_by: null,
      kind: null,
      access_level: "org",
    });
  });

  it("enforces 3-layer OG stripping on org-only pages and clears metadata on public -> org transition", async () => {
    const ORG_ID = randomUUID();
    await seedOrg(database.db, ORG_ID, "Acme Corp", [
      { userId: ARJUN, role: "user" },
    ]);
    const previewApp = testApp(database, undefined, {
      stash,
      previews: {
        template:
          '<title>__TITLE__</title><meta name="og:description" content="__ABOUT__">',
        drawer: {
          picture: async () => Buffer.from("fake-png"),
        } as unknown as NonNullable<
          Parameters<typeof testApp>[2]
        >["previews"] extends infer P
          ? P extends { drawer: infer D }
            ? D
            : never
          : never,
      },
    });
    const previewHost = await registered(previewApp, ARJUN, "host");
    const hostPut = (
      page: ReturnType<typeof link>,
      extraHeaders: Record<string, string>,
    ) => {
      const path = `/v1/pages/${page.id}`;
      const bodyStr = "c2VhbGVk";
      return previewApp.request(path, {
        method: "PUT",
        body: bodyStr,
        headers: {
          "content-type": "application/octet-stream",
          "x-body-sha256": bodySha256(new TextEncoder().encode(bodyStr)),
          "x-page-viewer-check": page.check,
          authorization: hostAuthorization(previewHost, "PUT", path, bodyStr),
          ...extraHeaders,
        },
      });
    };

    // Layer 2: PUT for org page strips title, shared_by, kind before storing in DB.
    const orgPage = link();
    expect(
      (
        await hostPut(orgPage, {
          "x-page-access": "org",
          "x-page-org-id": ORG_ID,
          "x-page-title": "Confidential M&A Plan",
          "x-page-shared-by": "Arjun",
          "x-page-kind": "Deck",
        })
      ).status,
    ).toBe(200);
    const storedOrg = await database.db
      .selectFrom("pages")
      .select(["title", "shared_by", "kind", "access_level"])
      .where("id", "=", orgPage.id)
      .executeTakeFirstOrThrow();
    expect(storedOrg).toEqual({
      title: null,
      shared_by: null,
      kind: null,
      access_level: "org",
    });

    // Layer 3: Even if DB somehow contains a title on a non-public row, preview routes return 404.
    await database.db
      .updateTable("pages")
      .set({ title: "Leaked Title", shared_by: "Arjun", kind: "Deck" })
      .where("id", "=", orgPage.id)
      .execute();
    expect(
      (await previewApp.request(`/internal/shared-pages/${orgPage.id}`)).status,
    ).toBe(404);
    expect(
      (
        await previewApp.request(
          `/internal/shared-pages/${orgPage.id}/preview.png`,
        )
      ).status,
    ).toBe(404);

    // Public page gets OG preview; switching public -> org via PATCH immediately strips DB fields & 404s preview.
    const pubPage = link();
    expect(
      (
        await hostPut(pubPage, {
          "x-page-access": "public",
          "x-page-org-id": ORG_ID,
          "x-page-title": "Public Launch Notes",
          "x-page-shared-by": "Arjun",
          "x-page-kind": "Artifact",
        })
      ).status,
    ).toBe(200);
    const pubPreview = await previewApp.request(
      `/internal/shared-pages/${pubPage.id}`,
    );
    expect(pubPreview.status).toBe(200);
    expect(await pubPreview.text()).toContain("Public Launch Notes");

    const arjunToken = await sessionToken(ARJUN);
    const lockdown = await previewApp.request(
      `/v1/pages/${pubPage.id}/access`,
      {
        method: "PATCH",
        headers: {
          "content-type": "application/json",
          authorization: `Bearer ${arjunToken}`,
        },
        body: JSON.stringify({ accessLevel: "org", orgId: ORG_ID }),
      },
    );
    expect(lockdown.status).toBe(200);
    expect(await lockdown.json()).toMatchObject({
      accessLevel: "org",
      orgId: ORG_ID,
    });
    const afterLockdown = await database.db
      .selectFrom("pages")
      .select(["title", "shared_by", "kind"])
      .where("id", "=", pubPage.id)
      .executeTakeFirstOrThrow();
    expect(afterLockdown).toEqual({
      title: null,
      shared_by: null,
      kind: null,
    });
    expect(
      (await previewApp.request(`/internal/shared-pages/${pubPage.id}`)).status,
    ).toBe(404);
  });

  it("supports PATCH /v1/pages/:id/access scope switching, org-admin lockdown, and PageAccessExtension policy hooks", async () => {
    const ORG_ID = randomUUID();
    await seedOrg(database.db, ORG_ID, "Acme Corp", [
      { userId: ARJUN, role: "user" },
      { userId: ADMIN, role: "admin" },
    ]);

    // 1. MIT default: creator switches org <-> public, org admin locks down member's public page, outsider gets 404.
    const page = link();
    expect(
      (
        await asHost(`/v1/pages/${page.id}`, "PUT", {
          body: "c2VhbGVk",
          headers: {
            "content-type": "application/octet-stream",
            "x-page-viewer-check": page.check,
            "x-page-access": "org",
            "x-page-org-id": ORG_ID,
          },
        })
      ).status,
    ).toBe(200);

    // Outsider cannot PATCH access (404).
    const outsiderToken = await sessionToken(OUTSIDER);
    expect(
      (
        await app.request(`/v1/pages/${page.id}/access`, {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${outsiderToken}`,
          },
          body: JSON.stringify({ accessLevel: "public" }),
        })
      ).status,
    ).toBe(404);

    // Creator switches org -> public in place; link now opens without auth.
    const arjunToken = await sessionToken(ARJUN);
    const makePublic = await app.request(`/v1/pages/${page.id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${arjunToken}`,
      },
      body: JSON.stringify({ accessLevel: "public" }),
    });
    expect(makePublic.status).toBe(200);
    expect(await makePublic.json()).toMatchObject({
      accessLevel: "public",
      orgId: ORG_ID,
    });
    expect((await view(page.id, page.proof)).status).toBe(200);

    // Org admin locks down creator's public page back to org; unauth view returns 401 immediately.
    const adminToken = await sessionToken(ADMIN);
    const adminLock = await app.request(`/v1/pages/${page.id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${adminToken}`,
      },
      body: JSON.stringify({ accessLevel: "org" }),
    });
    expect(adminLock.status).toBe(200);
    expect(await adminLock.json()).toMatchObject({
      accessLevel: "org",
      orgId: ORG_ID,
    });
    expect((await view(page.id, page.proof)).status).toBe(401);

    // 2. PageAccessExtension seam: EE policy (allowPublicLinks: false + single-tenant auto-binding).
    const eeExtension: ServerExtension = {
      pageAccess: {
        async authorizePublish(_db, input) {
          if (input.requestedAccessLevel === "public") {
            return {
              allowed: false,
              status: 403,
              code: "public_links_disabled",
              message: "Public links are disabled by organization policy.",
            };
          }
          // Single-tenant OIDC auto-binding: default to org + ORG_ID when client omits headers.
          return {
            allowed: true,
            accessLevel: "org",
            orgId: input.orgId ?? ORG_ID,
            projectId: input.projectId,
          };
        },
        async authorizeChangeAccess(_db, input) {
          if (input.nextAccessLevel === "public") {
            return {
              allowed: false,
              status: 403,
              code: "public_links_disabled",
              message: "Public links are disabled by organization policy.",
            };
          }
          return {
            allowed: true,
            accessLevel: input.nextAccessLevel,
            orgId: input.nextOrgId ?? input.currentOrgId ?? ORG_ID,
            projectId: input.nextProjectId ?? input.currentProjectId,
          };
        },
      },
    };
    const eeApp = testApp(database, undefined, {
      stash,
      extension: eeExtension,
    });
    const eeHost = await registered(eeApp, ARJUN, "host");
    const eePut = (
      target: ReturnType<typeof link>,
      extraHeaders: Record<string, string> = {},
    ) => {
      const path = `/v1/pages/${target.id}`;
      const bodyStr = "c2VhbGVk";
      return eeApp.request(path, {
        method: "PUT",
        body: bodyStr,
        headers: {
          "content-type": "application/octet-stream",
          "x-body-sha256": bodySha256(new TextEncoder().encode(bodyStr)),
          "x-page-viewer-check": target.check,
          authorization: hostAuthorization(eeHost, "PUT", path, bodyStr),
          ...extraHeaders,
        },
      });
    };

    // Omitting x-page-access / x-page-org-id auto-binds to org + ORG_ID on EE.
    const autoPage = link();
    const autoRes = await eePut(autoPage);
    expect(autoRes.status).toBe(200);
    expect(await autoRes.json()).toMatchObject({
      accessLevel: "org",
      orgId: ORG_ID,
    });

    // Explicitly requesting public on PUT is refused with 403 public_links_disabled.
    const deniedPub = await eePut(link(), { "x-page-access": "public" });
    expect(deniedPub.status).toBe(403);
    expect(await deniedPub.json()).toMatchObject({
      error: { code: "public_links_disabled" },
    });

    // Attempting PATCH to public is also refused with 403 public_links_disabled.
    const deniedPatch = await eeApp.request(`/v1/pages/${autoPage.id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${arjunToken}`,
      },
      body: JSON.stringify({ accessLevel: "public" }),
    });
    expect(deniedPatch.status).toBe(403);
    expect(await deniedPatch.json()).toMatchObject({
      error: { code: "public_links_disabled" },
    });
  });

  it("blocks offboarded creators from PATCHing access and prevents stripping/rebinding orgId across PATCH and upload paths", async () => {
    const ORG_1 = randomUUID();
    const ORG_2 = randomUUID();
    const CREATOR = "user_offboarded";
    await seedOrg(database.db, ORG_1, "Org One", [
      { userId: CREATOR, role: "user" },
      { userId: ADMIN, role: "admin" },
    ]);
    await seedOrg(database.db, ORG_2, "Org Two", [
      { userId: CREATOR, role: "owner" },
      { userId: ADMIN, role: "admin" },
    ]);

    const { client: r2, objects, fakeFetch } = createFakeR2();
    const r2Stash = new StashFiles({ r2, key: randomBytes(32) });
    const seenPublish: Array<{
      isUpdate: boolean;
      orgId: string | null;
      currentOrgId: string | null;
      currentAccessLevel: string | null;
    }> = [];
    const extApp = testApp(database, undefined, {
      stash: r2Stash,
      extension: {
        pageAccess: {
          async authorizePublish(db, input) {
            seenPublish.push({
              isUpdate: input.isUpdate,
              orgId: input.orgId,
              currentOrgId: input.currentOrgId,
              currentAccessLevel: input.currentAccessLevel,
            });
            if (input.orgId) {
              const member = await db
                .selectFrom("org_users")
                .select("role")
                .where("org_id", "=", input.orgId)
                .where("user_id", "=", input.userId)
                .executeTakeFirst();
              if (!member || member.role === "guest") {
                return {
                  allowed: false,
                  status: 403,
                  code: "org_access_denied",
                };
              }
            }
            return {
              allowed: true,
              accessLevel: input.accessLevel,
              orgId: input.orgId,
              projectId: input.projectId,
            };
          },
        },
      },
    });
    const creatorHost = await registered(extApp, CREATOR, "host");
    const creatorToken = await sessionToken(CREATOR);
    const adminToken = await sessionToken(ADMIN);

    const creatorReq = (
      path: string,
      method: string,
      body?: string,
      extraHeaders: Record<string, string> = {},
    ) => {
      const bodyStr = body ?? "";
      const sha = bodySha256(new TextEncoder().encode(bodyStr));
      return extApp.request(path, {
        method,
        ...(body !== undefined ? { body } : {}),
        headers: {
          ...extraHeaders,
          authorization: hostAuthorization(creatorHost, method, path, bodyStr),
          ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
        },
      });
    };

    const page = link();
    expect(
      (
        await creatorReq(`/v1/pages/${page.id}`, "PUT", "c2VhbGVkLW9yZzE", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": page.check,
          "x-page-access": "org",
          "x-page-org-id": ORG_1,
        })
      ).status,
    ).toBe(200);

    // P2 #2: single-blob R2 put uses `private, no-store` (never `max-age=300, immutable`),
    // and presigned GET URL includes `response-cache-control=private, no-store`.
    const storedBlob = [...objects.values()][0];
    expect(storedBlob?.cacheControl).toBe("private, no-store");
    const signedGet = await extApp.request(`/v1/pages/${page.id}`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${creatorToken}`,
      },
    });
    expect(signedGet.status).toBe(302);
    const signedLocation = new URL(signedGet.headers.get("location") ?? "");
    expect(signedLocation.searchParams.get("X-Amz-Expires")).toBe("120");
    expect(signedLocation.searchParams.get("response-cache-control")).toBe(
      "private, no-store",
    );

    // P0: active creator and ORG_1 admin cannot strip or rebind org_id via PATCH.
    for (const token of [creatorToken, adminToken]) {
      const emptyOrgPatch = await extApp.request(
        `/v1/pages/${page.id}/access`,
        {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${token}`,
          },
          body: JSON.stringify({ accessLevel: "public", orgId: "" }),
        },
      );
      expect(emptyOrgPatch.status).toBe(400);

      const rebindOrgPatch = await extApp.request(
        `/v1/pages/${page.id}/access`,
        {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${token}`,
          },
          body: JSON.stringify({ accessLevel: "public", orgId: ORG_2 }),
        },
      );
      expect(rebindOrgPatch.status).toBe(403);
    }

    // P1 #1: PUT and startPageUpload reject stripping or rebinding org_id on updates.
    expect(
      (
        await creatorReq(`/v1/pages/${page.id}`, "PUT", "c2VhbGVkLWVkaXQ", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": page.check,
          "x-page-access": "public",
          "x-page-org-id": "",
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await creatorReq(`/v1/pages/${page.id}`, "PUT", "c2VhbGVkLWVkaXQ", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": page.check,
          "x-page-access": "org",
          "x-page-org-id": ORG_2,
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await creatorReq(
          `/v1/pages/${page.id}/uploads`,
          "POST",
          JSON.stringify({
            viewerCheck: page.check,
            manifestSize: 16,
            assets: [],
            accessLevel: "public",
            orgId: "",
          }),
          { "content-type": "application/json" },
        )
      ).status,
    ).toBe(403);
    expect(
      (
        await creatorReq(
          `/v1/pages/${page.id}/uploads`,
          "POST",
          JSON.stringify({
            viewerCheck: page.check,
            manifestSize: 16,
            assets: [],
            accessLevel: "org",
            orgId: ORG_2,
          }),
          { "content-type": "application/json" },
        )
      ).status,
    ).toBe(403);

    // Legitimate PATCH toggle keeps ORG_1 and passes currentOrgId + currentAccessLevel to authorizePublish fallback.
    seenPublish.length = 0;
    const togglePublic = await extApp.request(`/v1/pages/${page.id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${creatorToken}`,
      },
      body: JSON.stringify({ accessLevel: "public" }),
    });
    expect(togglePublic.status).toBe(200);
    expect(seenPublish[seenPublish.length - 1]).toEqual({
      isUpdate: true,
      orgId: ORG_1,
      currentOrgId: ORG_1,
      currentAccessLevel: "org",
    });

    // P1 #1 (TOCTOU): start chunked upload while page is public, then admin locks page to org before commit.
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(64).fill(9);
    const startRes = await creatorReq(
      `/v1/pages/${page.id}/uploads`,
      "POST",
      JSON.stringify({
        viewerCheck: page.check,
        title: "Leaked Title If Reverted",
        manifestSize: manifestBytes.byteLength,
        assets: [{ id: "a0", size: assetBytes.byteLength }],
        accessLevel: "public",
      }),
      { "content-type": "application/json" },
    );
    expect(startRes.status).toBe(200);
    const uploadSession = (await startRes.json()) as {
      revision: string;
      manifest: { url: string; contentType: string };
      assets: Array<{ id: string; url: string; contentType: string }>;
    };
    const assetSlot = uploadSession.assets[0];
    if (!assetSlot) throw new Error("expected asset upload slot");
    expect(
      (
        await fakeFetch(uploadSession.manifest.url, {
          method: "PUT",
          headers: {
            "content-type": uploadSession.manifest.contentType,
            "content-length": String(manifestBytes.byteLength),
          },
          body: manifestBytes,
        })
      ).status,
    ).toBe(200);
    expect(
      (
        await fakeFetch(assetSlot.url, {
          method: "PUT",
          headers: {
            "content-type": assetSlot.contentType,
            "content-length": String(assetBytes.byteLength),
          },
          body: assetBytes,
        })
      ).status,
    ).toBe(200);

    // Admin locks page public -> org while upload is in flight.
    expect(
      (
        await extApp.request(`/v1/pages/${page.id}/access`, {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${adminToken}`,
          },
          body: JSON.stringify({ accessLevel: "org" }),
        })
      ).status,
    ).toBe(200);

    // Commit MUST NOT revert access_level to public or restore preview title.
    const commitRes = await creatorReq(
      `/v1/pages/${page.id}/uploads/${uploadSession.revision}/commit`,
      "POST",
    );
    expect(commitRes.status).toBe(200);
    expect(await commitRes.json()).toMatchObject({
      accessLevel: "org",
      orgId: ORG_1,
    });
    const unauthAfterCommit = await extApp.request(`/v1/pages/${page.id}`, {
      headers: { "x-page-proof": page.proof },
    });
    expect(unauthAfterCommit.status).toBe(401);
    const dbRowAfterCommit = await database.db
      .selectFrom("pages")
      .select(["access_level", "org_id", "title"])
      .where("id", "=", page.id)
      .executeTakeFirstOrThrow();
    expect(dbRowAfterCommit).toEqual({
      access_level: "org",
      org_id: ORG_1,
      title: null,
    });

    // Chunked asset presigned GET also carries response-cache-control=private, no-store.
    const assetGetRes = await extApp.request(`/v1/pages/${page.id}/assets/a0`, {
      headers: {
        "x-page-proof": page.proof,
        authorization: `Bearer ${creatorToken}`,
      },
    });
    expect(assetGetRes.status).toBe(200);
    const { url: signedAssetUrl } = (await assetGetRes.json()) as {
      url: string;
    };
    const parsedAssetUrl = new URL(signedAssetUrl);
    expect(parsedAssetUrl.searchParams.get("X-Amz-Expires")).toBe("120");
    expect(parsedAssetUrl.searchParams.get("response-cache-control")).toBe(
      "private, no-store",
    );

    // P0: Offboard CREATOR from ORG_1 (while keeping CREATOR in ORG_2).
    // CREATOR must immediately lose ability to PATCH access or PUT/upload updates on ORG_1's page.
    await database.db
      .deleteFrom("org_users")
      .where("org_id", "=", ORG_1)
      .where("user_id", "=", CREATOR)
      .execute();

    // Test MIT default path (no extension) for offboarded creator PATCH.
    const mitPatch = await app.request(`/v1/pages/${page.id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${creatorToken}`,
      },
      body: JSON.stringify({ accessLevel: "public" }),
    });
    expect(mitPatch.status).toBe(403);
    expect(await mitPatch.json()).toMatchObject({
      error: { code: "org_access_denied" },
    });

    // Offboarded creator also cannot PUT or startPageUpload on ORG_1's page.
    expect(
      (
        await creatorReq(`/v1/pages/${page.id}`, "PUT", "c2VhbGVkLWV4", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": page.check,
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await creatorReq(
          `/v1/pages/${page.id}/uploads`,
          "POST",
          JSON.stringify({
            viewerCheck: page.check,
            manifestSize: 16,
            assets: [],
          }),
          { "content-type": "application/json" },
        )
      ).status,
    ).toBe(403);

    // Page stays locked to ORG_1.
    const finalRow = await database.db
      .selectFrom("pages")
      .select(["access_level", "org_id"])
      .where("id", "=", page.id)
      .executeTakeFirstOrThrow();
    expect(finalRow).toEqual({ access_level: "org", org_id: ORG_1 });
  });

  it("sets privacy headers on ?download= asset streams and invalidates public download tokens upon public -> org lockdown", async () => {
    const ORG_ID = randomUUID();
    await seedOrg(database.db, ORG_ID, "Proxy Lockdown Org", [
      { userId: ARJUN, role: "user" },
      { userId: ADMIN, role: "admin" },
    ]);

    const { client: s3, fakeFetch } = createFakeR2({
      endpoint: "https://s3.us-east-1.amazonaws.com",
      region: "us-east-1",
      directBrowserReads: false,
    });
    const s3Stash = new StashFiles({ r2: s3, key: null });
    const proxyApp = testApp(database, undefined, {
      stash: s3Stash,
      featureStash: false,
    });
    const proxyHost = await registered(proxyApp, ARJUN, "host");
    const arjunToken = await sessionToken(ARJUN);
    const adminToken = await sessionToken(ADMIN);

    const hostReq = (path: string, method: string, body?: string) =>
      proxyApp.request(path, {
        method,
        ...(body !== undefined ? { body } : {}),
        headers: {
          ...(body !== undefined ? { "content-type": "application/json" } : {}),
          authorization: hostAuthorization(proxyHost, method, path, body ?? ""),
        },
      });

    const page = link();
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(256);
    for (let i = 0; i < assetBytes.length; i += 1) assetBytes[i] = i & 0xff;

    const startRes = await hostReq(
      `/v1/pages/${page.id}/uploads`,
      "POST",
      JSON.stringify({
        viewerCheck: page.check,
        manifestSize: manifestBytes.byteLength,
        assets: [{ id: "a0", size: assetBytes.byteLength }],
        accessLevel: "public",
        orgId: ORG_ID,
      }),
    );
    expect(startRes.status).toBe(200);
    const session = (await startRes.json()) as {
      revision: string;
      manifest: { url: string; contentType: string };
      assets: Array<{ id: string; url: string; contentType: string }>;
    };
    const assetSlot = session.assets[0];
    if (!assetSlot) throw new Error("expected asset slot");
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
    expect(
      (
        await fakeFetch(assetSlot.url, {
          method: "PUT",
          headers: {
            "content-type": assetSlot.contentType,
            "content-length": String(assetBytes.byteLength),
          },
          body: assetBytes,
        })
      ).status,
    ).toBe(200);
    expect(
      (
        await hostReq(
          `/v1/pages/${page.id}/uploads/${session.revision}/commit`,
          "POST",
        )
      ).status,
    ).toBe(200);

    // 1. Mint a public ?download= token and verify it works while public.
    const pubUrlRes = await proxyApp.request(`/v1/pages/${page.id}/assets/a0`, {
      headers: { "x-page-proof": page.proof },
    });
    expect(pubUrlRes.status).toBe(200);
    const { url: publicDownloadUrl } = (await pubUrlRes.json()) as {
      url: string;
    };
    const parsedPubUrl = new URL(publicDownloadUrl);
    const pubStreamRes = await proxyApp.request(
      `${parsedPubUrl.pathname}${parsedPubUrl.search}`,
    );
    expect(pubStreamRes.status).toBe(200);
    expect(new Uint8Array(await pubStreamRes.arrayBuffer())).toEqual(
      assetBytes,
    );

    // 2. Admin locks page public -> org via PATCH.
    expect(
      (
        await proxyApp.request(`/v1/pages/${page.id}/access`, {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${adminToken}`,
          },
          body: JSON.stringify({ accessLevel: "org" }),
        })
      ).status,
    ).toBe(200);

    // 3. Previously minted public ?download= token is rejected IMMEDIATELY with 403 + private headers.
    const stalePubRes = await proxyApp.request(
      `${parsedPubUrl.pathname}${parsedPubUrl.search}`,
    );
    expect(stalePubRes.status).toBe(403);
    expect(stalePubRes.headers.get("cache-control")).toBe("private, no-store");
    expect(stalePubRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(stalePubRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");

    // 4. Fresh member-minted private ?download= token streams 200, 206, and 416 with privacy headers.
    const privUrlRes = await proxyApp.request(
      `/v1/pages/${page.id}/assets/a0`,
      {
        headers: {
          "x-page-proof": page.proof,
          authorization: `Bearer ${arjunToken}`,
        },
      },
    );
    expect(privUrlRes.status).toBe(200);
    const { url: privateDownloadUrl } = (await privUrlRes.json()) as {
      url: string;
    };
    const parsedPrivUrl = new URL(privateDownloadUrl);
    const pathAndQuery = `${parsedPrivUrl.pathname}${parsedPrivUrl.search}`;

    const fullPrivRes = await proxyApp.request(pathAndQuery);
    expect(fullPrivRes.status).toBe(200);
    expect(fullPrivRes.headers.get("cache-control")).toBe("private, no-store");
    expect(fullPrivRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(fullPrivRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(new Uint8Array(await fullPrivRes.arrayBuffer())).toEqual(assetBytes);

    const rangePrivRes = await proxyApp.request(pathAndQuery, {
      headers: { range: "bytes=16-47" },
    });
    expect(rangePrivRes.status).toBe(206);
    expect(rangePrivRes.headers.get("cache-control")).toBe("private, no-store");
    expect(rangePrivRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(rangePrivRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(new Uint8Array(await rangePrivRes.arrayBuffer())).toEqual(
      assetBytes.subarray(16, 48),
    );

    const invalidRangeRes = await proxyApp.request(pathAndQuery, {
      headers: { range: "bytes=invalid" },
    });
    expect(invalidRangeRes.status).toBe(416);
    expect(invalidRangeRes.headers.get("cache-control")).toBe(
      "private, no-store",
    );
    expect(invalidRangeRes.headers.get("referrer-policy")).toBe("no-referrer");
    expect(invalidRangeRes.headers.get("x-robots-tag")).toBe(
      "noindex, nofollow",
    );
  });

  it("runs actor authorization before org_id immutability checks on PATCH /v1/pages/:id/access (no existence or org_id oracle)", async () => {
    const ORG_1 = randomUUID();
    const ORG_2 = randomUUID();
    await seedOrg(database.db, ORG_1, "Target Org", [
      { userId: ARJUN, role: "user" },
      { userId: ADMIN, role: "admin" },
    ]);
    await seedOrg(database.db, ORG_2, "Other Org", [
      { userId: OUTSIDER, role: "owner" },
      { userId: ARJUN, role: "user" },
      { userId: ADMIN, role: "admin" },
    ]);

    const page = link();
    expect(
      (
        await asHost(`/v1/pages/${page.id}`, "PUT", {
          body: "c2VhbGVk",
          headers: {
            "content-type": "application/octet-stream",
            "x-page-viewer-check": page.check,
            "x-page-access": "org",
            "x-page-org-id": ORG_1,
          },
        })
      ).status,
    ).toBe(200);

    const arjunToken = await sessionToken(ARJUN);
    const adminToken = await sessionToken(ADMIN);
    const outsiderToken = await sessionToken(OUTSIDER);

    const missingRes = await app.request(`/v1/pages/${link().id}/access`, {
      method: "PATCH",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${outsiderToken}`,
      },
      body: JSON.stringify({ accessLevel: "org", orgId: ORG_2 }),
    });
    expect(missingRes.status).toBe(404);
    const missingErr = (await missingRes.json()) as {
      error: { code: string; message: string };
    };

    // 1. Without a pageAccess extension: outsider always receives identical 404 regardless of orgId.
    for (const payload of [
      { accessLevel: "org", orgId: ORG_2 },
      { accessLevel: "org", orgId: ORG_1 },
      { accessLevel: "public", orgId: " " },
      { accessLevel: "public" },
    ]) {
      const res = await app.request(`/v1/pages/${page.id}/access`, {
        method: "PATCH",
        headers: {
          "content-type": "application/json",
          authorization: `Bearer ${outsiderToken}`,
        },
        body: JSON.stringify(payload),
      });
      expect(res.status).toBe(404);
      const body = (await res.json()) as {
        error: { code: string; message: string };
      };
      expect([body.error.code, body.error.message]).toEqual([
        missingErr.error.code,
        missingErr.error.message,
      ]);
    }

    // Store-level direct call with orgId: null also returns 404 for outsider.
    await expect(
      updatePageAccess(database.db, OUTSIDER, page.id, {
        accessLevel: "public",
        orgId: null as unknown as string,
      }),
    ).rejects.toMatchObject({ status: 404, code: "not_found" });

    // Authorized creator and org admin attempting to rebind or strip orgId still get 403.
    for (const token of [arjunToken, adminToken]) {
      for (const payload of [
        { accessLevel: "org", orgId: ORG_2 },
        { accessLevel: "public", orgId: " " },
      ]) {
        const res = await app.request(`/v1/pages/${page.id}/access`, {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${token}`,
          },
          body: JSON.stringify(payload),
        });
        expect(res.status).toBe(403);
      }
    }
    for (const actorId of [ARJUN, ADMIN]) {
      await expect(
        updatePageAccess(database.db, actorId, page.id, {
          accessLevel: "public",
          orgId: null as unknown as string,
        }),
      ).rejects.toMatchObject({ status: 403, code: "forbidden" });
    }

    // 2. With a pageAccess.authorizeChangeAccess extension: hook runs before org immutability check.
    const seenChangeCalls: Array<{
      actorUserId: string;
      currentOrgId: string | null;
      nextOrgId: string | null;
    }> = [];
    const ext: ServerExtension = {
      pageAccess: {
        async authorizeChangeAccess(db, input) {
          seenChangeCalls.push({
            actorUserId: input.actorUserId,
            currentOrgId: input.currentOrgId,
            nextOrgId: input.nextOrgId,
          });
          const isOwner = input.actorUserId === input.ownerUserId;
          const member = input.currentOrgId
            ? await db
                .selectFrom("org_users")
                .select("role")
                .where("org_id", "=", input.currentOrgId)
                .where("user_id", "=", input.actorUserId)
                .executeTakeFirst()
            : undefined;
          const isAdmin = member?.role === "owner" || member?.role === "admin";
          if (!isOwner && !isAdmin) {
            return {
              allowed: false,
              status: 404,
              code: "not_found",
              message: "The account shares no page with that id.",
            };
          }
          // Intentionally allow so we also assert MIT enforces post-authz org immutability (403).
          return {
            allowed: true,
            accessLevel: input.nextAccessLevel,
            orgId: input.nextOrgId ?? input.currentOrgId,
            projectId: input.nextProjectId,
          };
        },
      },
    };
    const extApp = testApp(database, undefined, { stash, extension: ext });

    for (const [payload, expectedNextOrgId] of [
      [{ accessLevel: "org", orgId: ORG_2 }, ORG_2],
      [{ accessLevel: "public", orgId: " " }, null],
    ] as const) {
      const res = await extApp.request(`/v1/pages/${page.id}/access`, {
        method: "PATCH",
        headers: {
          "content-type": "application/json",
          authorization: `Bearer ${outsiderToken}`,
        },
        body: JSON.stringify(payload),
      });
      expect(res.status).toBe(404);
      expect(seenChangeCalls[seenChangeCalls.length - 1]).toEqual({
        actorUserId: OUTSIDER,
        currentOrgId: ORG_1,
        nextOrgId: expectedNextOrgId,
      });
    }

    await expect(
      updatePageAccess(
        database.db,
        OUTSIDER,
        page.id,
        {
          accessLevel: "public",
          orgId: null as unknown as string,
        },
        ext,
      ),
    ).rejects.toMatchObject({ status: 404, code: "not_found" });
    expect(seenChangeCalls[seenChangeCalls.length - 1]).toEqual({
      actorUserId: OUTSIDER,
      currentOrgId: ORG_1,
      nextOrgId: null,
    });

    // Authorized creator and admin still receive 403 when attempting to rebind or strip orgId.
    for (const token of [arjunToken, adminToken]) {
      for (const payload of [
        { accessLevel: "org", orgId: ORG_2 },
        { accessLevel: "public", orgId: " " },
      ]) {
        const res = await extApp.request(`/v1/pages/${page.id}/access`, {
          method: "PATCH",
          headers: {
            "content-type": "application/json",
            authorization: `Bearer ${token}`,
          },
          body: JSON.stringify(payload),
        });
        expect(res.status).toBe(403);
      }
    }
    for (const actorId of [ARJUN, ADMIN]) {
      await expect(
        updatePageAccess(
          database.db,
          actorId,
          page.id,
          {
            accessLevel: "public",
            orgId: null as unknown as string,
          },
          ext,
        ),
      ).rejects.toMatchObject({ status: 403, code: "forbidden" });
    }
  });

  it("passes phase ('put', 'upload_start', 'upload_commit') to PageAccessExtension.authorizePublish", async () => {
    const ORG_ID = randomUUID();
    await seedOrg(database.db, ORG_ID, "Phase Org", [
      { userId: ARJUN, role: "user" },
    ]);

    const { client: r2, fakeFetch } = createFakeR2();
    const r2Stash = new StashFiles({ r2, key: randomBytes(32) });
    const seen: Array<{
      pageId: string;
      phase: PagePublishPhase | undefined;
      isUpdate: boolean;
      currentAccessLevel: string | null;
      accessLevel: string;
    }> = [];

    const phaseApp = testApp(database, undefined, {
      stash: r2Stash,
      extension: {
        pageAccess: {
          async authorizePublish(_db, input) {
            seen.push({
              pageId: input.pageId,
              phase: input.phase,
              isUpdate: input.isUpdate,
              currentAccessLevel: input.currentAccessLevel,
              accessLevel: input.accessLevel,
            });
            return {
              allowed: true,
              accessLevel: input.accessLevel,
              orgId: input.orgId,
              projectId: input.projectId,
            };
          },
        },
      },
    });
    const phaseHost = await registered(phaseApp, ARJUN, "host");
    const hostReq = (
      path: string,
      method: string,
      body?: string,
      extraHeaders: Record<string, string> = {},
    ) => {
      const bodyStr = body ?? "";
      const sha = bodySha256(new TextEncoder().encode(bodyStr));
      return phaseApp.request(path, {
        method,
        ...(body !== undefined ? { body } : {}),
        headers: {
          ...extraHeaders,
          authorization: hostAuthorization(phaseHost, method, path, bodyStr),
          ...(method === "PUT" ? { "x-body-sha256": sha } : {}),
        },
      });
    };

    // 1. putPage (create + update) -> phase: "put"
    const putTarget = link();
    expect(
      (
        await hostReq(`/v1/pages/${putTarget.id}`, "PUT", "c2VhbGVkLXYx", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": putTarget.check,
          "x-page-access": "org",
          "x-page-org-id": ORG_ID,
        })
      ).status,
    ).toBe(200);
    expect(
      (
        await hostReq(`/v1/pages/${putTarget.id}`, "PUT", "c2VhbGVkLXYy", {
          "content-type": "application/octet-stream",
          "x-page-viewer-check": putTarget.check,
          "x-page-access": "public",
          "x-page-org-id": ORG_ID,
        })
      ).status,
    ).toBe(200);

    // 2. Chunked upload create + update -> phase: "upload_start" then "upload_commit"
    const uploadTarget = link();
    const manifestBytes = new TextEncoder().encode("c2VhbGVkLW1hbmlmZXN0");
    const assetBytes = new Uint8Array(64).fill(5);

    const runChunkedUpload = async (accessLevel: "org" | "public") => {
      const startRes = await hostReq(
        `/v1/pages/${uploadTarget.id}/uploads`,
        "POST",
        JSON.stringify({
          viewerCheck: uploadTarget.check,
          manifestSize: manifestBytes.byteLength,
          assets: [{ id: "a0", size: assetBytes.byteLength }],
          accessLevel,
          orgId: ORG_ID,
        }),
        { "content-type": "application/json" },
      );
      expect(startRes.status).toBe(200);
      const session = (await startRes.json()) as {
        revision: string;
        manifest: { url: string; contentType: string };
        assets: Array<{ id: string; url: string; contentType: string }>;
      };
      const slot = session.assets[0];
      if (!slot) throw new Error("expected asset upload slot");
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
      expect(
        (
          await fakeFetch(slot.url, {
            method: "PUT",
            headers: {
              "content-type": slot.contentType,
              "content-length": String(assetBytes.byteLength),
            },
            body: assetBytes,
          })
        ).status,
      ).toBe(200);
      expect(
        (
          await hostReq(
            `/v1/pages/${uploadTarget.id}/uploads/${session.revision}/commit`,
            "POST",
          )
        ).status,
      ).toBe(200);
    };

    await runChunkedUpload("public");
    await runChunkedUpload("org");

    expect(seen).toEqual([
      {
        pageId: putTarget.id,
        phase: "put",
        isUpdate: false,
        currentAccessLevel: null,
        accessLevel: "org",
      },
      {
        pageId: putTarget.id,
        phase: "put",
        isUpdate: true,
        currentAccessLevel: "org",
        accessLevel: "public",
      },
      {
        pageId: uploadTarget.id,
        phase: "upload_start",
        isUpdate: false,
        currentAccessLevel: null,
        accessLevel: "public",
      },
      {
        pageId: uploadTarget.id,
        phase: "upload_commit",
        isUpdate: false,
        currentAccessLevel: null,
        accessLevel: "public",
      },
      {
        pageId: uploadTarget.id,
        phase: "upload_start",
        isUpdate: true,
        currentAccessLevel: "public",
        accessLevel: "org",
      },
      {
        pageId: uploadTarget.id,
        phase: "upload_commit",
        isUpdate: true,
        currentAccessLevel: "public",
        accessLevel: "org",
      },
    ]);
  });
});
