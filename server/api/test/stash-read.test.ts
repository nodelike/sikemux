import { randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { serve } from "@hono/node-server";
import { Hono } from "hono";
import { pino } from "pino";
import { afterEach, describe, expect, it } from "vitest";

import type { Logger } from "../src/log.ts";
import { StashFiles, stashObjectKey } from "../src/stash/files.ts";
import { R2Client } from "../src/storage/r2.ts";

const ITEM_ID = "A".repeat(22);

function recordingLogger(): {
  log: Logger;
  errors: Array<Record<string, unknown>>;
} {
  const errors: Array<Record<string, unknown>> = [];
  const log = pino(
    { level: "debug" },
    {
      write(chunk: string) {
        const entry = JSON.parse(chunk) as Record<string, unknown>;
        if (typeof entry.level === "number" && entry.level >= 50)
          errors.push(entry);
      },
    },
  );
  return { log, errors };
}

function r2For(endpoint: string, fetchImpl?: typeof fetch): R2Client {
  return new R2Client(
    {
      endpoint,
      bucket: "test-bucket",
      accessKeyId: "ak-test",
      secretAccessKey: "sk-test",
      publicOrigin: null,
    },
    fetchImpl ? { fetch: fetchImpl } : {},
  );
}

const tempDirs: string[] = [];
afterEach(() => {
  for (const dir of tempDirs.splice(0))
    rmSync(dir, { recursive: true, force: true });
});

function makeTempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-stash-read-"));
  tempDirs.push(dir);
  return dir;
}

describe("StashFiles.read abort & error handling (SIKEMUX-API-M)", () => {
  it("suppresses error logs and closes upstream R2 stream on mid-download HTTP disconnect", async () => {
    const key = randomBytes(32);
    const payload = randomBytes(512 * 1024);
    const stored = new Map<string, Uint8Array>();

    // First encrypt into an in-memory object using StashFiles.write.
    const writer = new StashFiles({
      key,
      r2: r2For("https://r2.example", async (input, init) => {
        const url = new URL(String(input));
        const objectKey = url.pathname.replace(/^\/test-bucket\//, "");
        if (init?.method === "PUT") {
          stored.set(objectKey, new Uint8Array(init.body as Uint8Array));
          return new Response(null, { status: 200 });
        }
        return new Response(null, { status: 404 });
      }),
    });
    await writer.write(
      ITEM_ID,
      (async function* () {
        yield payload;
      })(),
      payload.byteLength,
    );
    const ciphertext = stored.get(stashObjectKey(ITEM_ID));
    if (!ciphertext) throw new Error("expected ciphertext in mock R2");

    let upstreamClosed = false;
    const r2Server = http.createServer((_req, res) => {
      res.writeHead(200, {
        "content-type": "application/octet-stream",
        "content-length": String(ciphertext.byteLength),
      });
      res.write(ciphertext.subarray(0, 64 * 1024));
      // Hold the rest of the response open so the client disconnects mid-stream.
      res.on("close", () => {
        upstreamClosed = true;
      });
    });
    await new Promise<void>((resolve) =>
      r2Server.listen(0, "127.0.0.1", resolve),
    );
    const r2Port = (r2Server.address() as AddressInfo).port;

    const { log, errors } = recordingLogger();
    const stash = new StashFiles({
      key,
      r2: r2For(`http://127.0.0.1:${r2Port}`),
    });

    const app = new Hono();
    app.get("/file", async (c) => {
      const stream = await stash.read(ITEM_ID, log, c.req.raw.signal);
      if (c.req.raw.signal.aborted) {
        await stream?.cancel().catch(() => {});
        return new Response(null, { status: 499 });
      }
      if (!stream) return c.text("missing", 404);
      return c.body(stream, 200, {
        "content-type": "application/octet-stream",
        "content-length": String(payload.byteLength),
      });
    });

    const apiServer = serve({
      fetch: app.fetch,
      hostname: "127.0.0.1",
      port: 0,
    });
    await new Promise<void>((resolve) => apiServer.once("listening", resolve));
    const apiPort = (apiServer.address() as AddressInfo).port;

    try {
      await new Promise<void>((resolve) => {
        const req = http.get(`http://127.0.0.1:${apiPort}/file`, (res) => {
          res.once("data", () => {
            req.destroy();
            setTimeout(resolve, 150);
          });
        });
        req.on("error", () => {});
      });

      expect(upstreamClosed).toBe(true);
      expect(errors).toEqual([]);
    } finally {
      await new Promise<void>((resolve) => apiServer.close(() => resolve()));
      await new Promise<void>((resolve) => r2Server.close(() => resolve()));
    }
  });

  it("aborts upstream R2 fetch cleanly when client disconnects before headers arrive", async () => {
    let upstreamClosed = false;
    const r2Server = http.createServer((req, _res) => {
      req.on("close", () => {
        upstreamClosed = true;
      });
    });
    await new Promise<void>((resolve) =>
      r2Server.listen(0, "127.0.0.1", resolve),
    );
    const r2Port = (r2Server.address() as AddressInfo).port;

    const { log, errors } = recordingLogger();
    const stash = new StashFiles({
      key: randomBytes(32),
      r2: r2For(`http://127.0.0.1:${r2Port}`),
    });

    const controller = new AbortController();
    const pending = stash.read(ITEM_ID, log, controller.signal);
    setTimeout(
      () => controller.abort("Client connection prematurely closed."),
      40,
    );

    try {
      const stream = await pending;
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(stream).toBeNull();
      expect(upstreamClosed).toBe(true);
      expect(errors).toEqual([]);
    } finally {
      await new Promise<void>((resolve) => r2Server.close(() => resolve()));
    }
  });

  it("suppresses error logs when a disk read stream is cancelled mid-read without a signal", async () => {
    const dir = makeTempDir();
    const stash = new StashFiles({ dir, key: randomBytes(32) });
    const payload = randomBytes(256 * 1024);
    await stash.write(
      ITEM_ID,
      (async function* () {
        yield payload;
      })(),
      payload.byteLength,
    );
    await stash.commit(ITEM_ID);

    const { log, errors } = recordingLogger();
    const stream = await stash.read(ITEM_ID, log);
    if (!stream) throw new Error("expected readable stream");

    const reader = stream.getReader();
    const first = await reader.read();
    expect(first.done).toBe(false);
    await reader.cancel();
    await new Promise((resolve) => setTimeout(resolve, 50));

    expect(errors).toEqual([]);
  });

  it("still logs an error when ciphertext is tampered on disk or R2", async () => {
    const dir = makeTempDir();
    const key = randomBytes(32);
    const diskStash = new StashFiles({ dir, key });
    const payload = randomBytes(64 * 1024);
    await diskStash.write(
      ITEM_ID,
      (async function* () {
        yield payload;
      })(),
      payload.byteLength,
    );
    await diskStash.commit(ITEM_ID);

    const filePath = join(dir, ITEM_ID);
    const tampered = Buffer.from(readFileSync(filePath));
    const last = tampered.length - 1;
    tampered[last] = (tampered[last] ?? 0) ^ 0xff;
    writeFileSync(filePath, tampered);

    const diskLogs = recordingLogger();
    const diskStream = await diskStash.read(ITEM_ID, diskLogs.log);
    if (!diskStream) throw new Error("expected readable disk stream");
    await expect(async () => {
      for await (const _ of diskStream) {
        // consume until GCM auth tag failure
      }
    }).rejects.toThrow();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(diskLogs.errors).toHaveLength(1);
    expect(diskLogs.errors[0]?.msg).toBe("a stashed file failed to read");

    const r2Stash = new StashFiles({
      key,
      r2: r2For("https://r2.example", async () => {
        return new Response(tampered, { status: 200 });
      }),
    });
    const r2Logs = recordingLogger();
    const r2Stream = await r2Stash.read(ITEM_ID, r2Logs.log);
    if (!r2Stream) throw new Error("expected readable R2 stream");
    await expect(async () => {
      for await (const _ of r2Stream) {
        // consume until GCM auth tag failure
      }
    }).rejects.toThrow();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(r2Logs.errors).toHaveLength(1);
    expect(r2Logs.errors[0]?.msg).toBe("a stashed file failed to read");
  });
});
