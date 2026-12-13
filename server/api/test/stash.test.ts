import { randomBytes } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ApiError, StashItem, StashList } from "@sikemux/protocol";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { bodySha256, requestMessage } from "../src/devices/signature.ts";
import { StashFiles } from "../src/stash/files.ts";
import {
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  signText,
  type TestDevice,
} from "./accounts.ts";
import { testApp } from "./support.ts";

const KISHORE = "user_kishore";

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;
let dir: string;
let host: TestDevice;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  dir = mkdtempSync(join(tmpdir(), "sikemux-stash-"));
  const stash = new StashFiles({ dir, key: randomBytes(32) });
  app = testApp(database, undefined, { stash });
  host = await registered(app, KISHORE, "host");
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

afterAll(() => drop());

let signedSecond = Math.floor(Date.now() / 1000);

function signedHostUpload(
  path: string,
  bytes: Uint8Array,
  headers: Record<string, string>,
) {
  const sha = bodySha256(bytes);
  const time = String(signedSecond--);
  const message = requestMessage("host", "POST", path, time, sha);
  return app.request(path, {
    method: "POST",
    body: Buffer.from(bytes),
    headers: {
      ...headers,
      authorization: `SikemuxHost ${host.key}.${time}.${signText(host, message)}`,
      "x-body-sha256": sha,
      "content-length": String(bytes.byteLength),
    },
  });
}

function signedHostJson(path: string, payload: unknown) {
  const text = JSON.stringify(payload);
  return app.request(path, {
    method: "POST",
    body: text,
    headers: {
      authorization: hostAuthorization(host, "POST", path, text),
      "content-type": "application/json",
    },
  });
}

it("stashes an attachment-only prompt with a 4.5 MB audio/mpeg file and empty text", async () => {
  const created = await signedHostJson("/v1/stash", {
    kind: "prompt",
    text: "",
    attachmentCount: 1,
  });
  expect(created.status).toBe(201);
  const prompt = (await created.json()) as StashItem;
  expect(prompt.kind).toBe("prompt");
  expect(prompt.text).toBe("");

  // Still hidden while its attachment is in flight.
  const beforeUpload = await app.request("/v1/stash", {
    headers: { authorization: hostAuthorization(host, "GET", "/v1/stash") },
  });
  expect(((await beforeUpload.json()) as StashList).items).toEqual([]);

  const mp3Bytes = new Uint8Array(Math.floor(4.5 * 1024 * 1024));
  mp3Bytes.set([0x49, 0x44, 0x33, 0x04], 0); // ID3 header
  mp3Bytes[mp3Bytes.length - 1] = 0xab;

  const uploaded = await signedHostUpload("/v1/stash", mp3Bytes, {
    "content-type": "audio/mpeg",
    "x-stash-name": encodeURIComponent("Dushyant recording.mp3"),
    "x-stash-prompt": prompt.id,
  });
  expect(uploaded.status).toBe(201);
  const attachment = (await uploaded.json()) as StashItem;
  expect(attachment.kind).toBe("file");
  expect(attachment.mime).toBe("audio/mpeg");
  expect(attachment.name).toBe("Dushyant recording.mp3");
  expect(attachment.size).toBe(mp3Bytes.byteLength);

  const listed = await app.request("/v1/stash", {
    headers: { authorization: hostAuthorization(host, "GET", "/v1/stash") },
  });
  expect(listed.status).toBe(200);
  const { items } = (await listed.json()) as StashList;
  expect(items).toHaveLength(1);
  expect(items[0]?.id).toBe(prompt.id);
  expect(items[0]?.text).toBe("");
  expect(items[0]?.attachments).toHaveLength(1);
  expect(items[0]?.attachments?.[0]?.name).toBe("Dushyant recording.mp3");
  expect(items[0]?.attachments?.[0]?.mime).toBe("audio/mpeg");
  expect(items[0]?.attachments?.[0]?.size).toBe(mp3Bytes.byteLength);

  const filePath = `/v1/stash/${attachment.id}/file`;
  const downloaded = await app.request(filePath, {
    headers: { authorization: hostAuthorization(host, "GET", filePath) },
  });
  expect(downloaded.status).toBe(200);
  const roundTripped = new Uint8Array(await downloaded.arrayBuffer());
  expect(roundTripped.byteLength).toBe(mp3Bytes.byteLength);
  expect(roundTripped[0]).toBe(0x49);
  expect(roundTripped[roundTripped.length - 1]).toBe(0xab);
});

it("rejects an empty prompt that has no attachments with a clear 400 reason", async () => {
  for (const text of ["", "   \n\t "]) {
    const response = await signedHostJson("/v1/stash", {
      kind: "prompt",
      text,
      attachmentCount: 0,
    });
    expect(response.status).toBe(400);
    const failed = (await response.json()) as ApiError;
    expect(failed.error.code).toBe("bad_request");
    expect(failed.error.message).toBe(
      "A stashed prompt needs text or at least one file.",
    );
  }
});

it("uploads a .json file attachment without misrouting it as a StashAdd JSON body", async () => {
  const created = await signedHostJson("/v1/stash", {
    kind: "prompt",
    text: "",
    attachmentCount: 1,
  });
  expect(created.status).toBe(201);
  const prompt = (await created.json()) as StashItem;

  const jsonFile = new TextEncoder().encode(JSON.stringify({ hello: "world" }));
  const uploaded = await signedHostUpload("/v1/stash", jsonFile, {
    "content-type": "application/json",
    "x-stash-name": encodeURIComponent("config.json"),
    "x-stash-prompt": prompt.id,
  });
  expect(uploaded.status).toBe(201);
  const attachment = (await uploaded.json()) as StashItem;
  expect(attachment.kind).toBe("file");
  expect(attachment.mime).toBe("application/json");
  expect(attachment.name).toBe("config.json");
});
