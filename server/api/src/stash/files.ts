import {
  createCipheriv,
  createDecipheriv,
  createHash,
  hkdfSync,
  randomBytes,
  type DecipherGCM,
} from "node:crypto";
import { open, readdir, rename, rm, stat } from "node:fs/promises";
import { join } from "node:path";
import { pipeline, Readable, Transform } from "node:stream";
import type { ReadableStream as WebReadableStream } from "node:stream/web";

import { ApiFailure } from "../http.ts";
import type { Logger } from "../log.ts";
import type { R2Client, R2Head, R2Object } from "../storage/r2.ts";
import { ITEM_ID } from "./items.ts";

const VERSION = Buffer.from([1]);
const NONCE_BYTES = 12;
const TAG_BYTES = 16;
const HEADER_BYTES = VERSION.length + NONCE_BYTES;
const PART = /^\.([A-Za-z0-9_-]{22})\.part$/;
/** How old a file without an item must be before a sweep deletes it, so uploads in flight survive. */
const SWEEP_GRACE_MS = 60 * 60 * 1000;
const STASH_PREFIX = "stash/";
const PAGES_PREFIX = "pages/";
const PAGE_PRESIGN_SECONDS = 300;

export interface Written {
  size: number;
  sha256: string;
}

export interface StashTarget {
  dir: string | null;
  r2: R2Client | null;
}

function assertItemId(id: string): string {
  if (!ITEM_ID.test(id)) throw new Error(`${id} is not a stash item id`);
  return id;
}

function pathOf(dir: string, id: string): string {
  return join(dir, assertItemId(id));
}

export function stashObjectKey(id: string): string {
  return `${STASH_PREFIX}${assertItemId(id)}`;
}

export const PAGE_ASSET_ID = /^[A-Za-z0-9_-]{1,64}$/;

function assertAssetId(assetId: string): string {
  if (!PAGE_ASSET_ID.test(assetId))
    throw new Error(`${assetId} is not a page asset id`);
  return assetId;
}

export function pageObjectKey(id: string): string {
  return `${PAGES_PREFIX}${assertItemId(id)}`;
}

export function pageAssetObjectKey(id: string, assetId: string): string {
  return `${PAGES_PREFIX}${assertItemId(id)}/${assertAssetId(assetId)}`;
}

function normalizeTarget(target: string | StashTarget): StashTarget {
  return typeof target === "string" ? { dir: target, r2: null } : target;
}

/**
 * Streaming AES-256-GCM decryptor for objects laid out as:
 *   [VERSION: 1][NONCE: 12][CIPHERTEXT: N][TAG: 16]
 * Holds only a 16-byte sliding tail buffer so large files decrypt in O(1) memory; a tampered or
 * truncated stream errors at its end.
 */
function decryptStream(id: string, key: Buffer): Transform {
  let header: Buffer = Buffer.alloc(0);
  let decipher: DecipherGCM | null = null;
  let tail: Buffer = Buffer.alloc(0);

  return new Transform({
    transform(chunk: Buffer, _encoding, callback) {
      let data = chunk;
      if (!decipher) {
        const need = HEADER_BYTES - header.length;
        if (data.length < need) {
          header = Buffer.concat([header, data]);
          callback();
          return;
        }
        header = Buffer.concat([header, data.subarray(0, need)]);
        data = data.subarray(need);
        if (header[0] !== VERSION[0]) {
          callback(new Error(`stash file ${id} has an unknown version`));
          return;
        }
        decipher = createDecipheriv(
          "aes-256-gcm",
          key,
          header.subarray(VERSION.length),
        );
      }
      if (data.length > 0) {
        const combined = tail.length > 0 ? Buffer.concat([tail, data]) : data;
        if (combined.length <= TAG_BYTES) {
          tail = combined;
        } else {
          const cipherChunk = combined.subarray(0, combined.length - TAG_BYTES);
          tail = Buffer.from(combined.subarray(combined.length - TAG_BYTES));
          const plain = decipher.update(cipherChunk);
          if (plain.length > 0) this.push(plain);
        }
      }
      callback();
    },
    flush(callback) {
      if (!decipher || tail.length < TAG_BYTES) {
        callback(new Error(`stash file ${id} is cut short`));
        return;
      }
      try {
        decipher.setAuthTag(tail);
        const final = decipher.final();
        if (final.length > 0) this.push(final);
        callback();
      } catch (error) {
        callback(error as Error);
      }
    },
  });
}

function decryptedWebStream(
  id: string,
  source: Readable,
  decrypt: Transform,
  log: Logger,
  signal?: AbortSignal,
): ReadableStream {
  let cancelled = false;
  const onAbort = () => {
    decrypt.destroy();
  };
  if (signal) {
    if (signal.aborted) decrypt.destroy();
    else signal.addEventListener("abort", onAbort, { once: true });
  }
  // Client disconnects cancel the web stream or abort the request signal; only log storage/decryption errors.
  pipeline(source, decrypt, (error) => {
    signal?.removeEventListener("abort", onAbort);
    if (error && !cancelled && !signal?.aborted)
      log.error({ err: error, id }, "a stashed file failed to read");
  });
  const reader = (
    Readable.toWeb(decrypt) as ReadableStream<Uint8Array>
  ).getReader();
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await reader.read();
        if (cancelled) return;
        if (done) controller.close();
        else controller.enqueue(value);
      } catch (error) {
        if (!cancelled && !signal?.aborted) throw error;
      }
    },
    cancel(reason) {
      cancelled = true;
      return reader.cancel(reason);
    },
  });
}

/**
 * Blob store for stashed files, mod files, and shared pages.
 *
 * When Cloudflare R2 is configured:
 * - Stash and mod files are written encrypted (AES-256-GCM under a per-id HKDF key, matching the
 *   on-disk wire format so existing files sync with rclone without re-encryption) to `stash/<id>`.
 *   Reads stream-decrypt through the API with O(1) memory, falling back to local `dir` during
 *   migration if `STASH_DIR` is still configured.
 * - Shared pages are already client-side sealed with the key in the viewer's URL fragment, so they
 *   are stored directly at `pages/<id>` and served via short-lived R2 presigned GET URLs ($0 egress
 *   from citadel), falling back to local `dir` for pre-migration pages.
 *
 * Without R2, everything lives on local disk under `dir`.
 */
export class StashFiles implements StashTarget {
  readonly dir: string | null;
  readonly r2: R2Client | null;
  private readonly key: Buffer | null;

  constructor({
    dir = null,
    key = null,
    r2 = null,
  }: {
    dir?: string | null;
    key?: Buffer | null;
    r2?: R2Client | null;
  }) {
    if (!dir && !r2)
      throw new Error("StashFiles needs a local directory or an R2 client");
    if (dir && !key)
      throw new Error("StashFiles needs a key when using a local directory");
    this.dir = dir;
    this.r2 = r2;
    this.key = key;
  }

  get hasKey(): boolean {
    return this.key !== null;
  }

  get hasDirectBrowserReads(): boolean {
    return Boolean(this.r2?.directBrowserReads);
  }

  private keyFor(id: string): Buffer {
    if (!this.key)
      throw new Error("No STASH_KEY is configured for server-encrypted files");
    return Buffer.from(
      hkdfSync("sha256", this.key, "", `sikemux-stash|${id}`, 32),
    );
  }

  private partOf(id: string): string {
    if (!this.dir) throw new Error("No local stash directory is configured");
    pathOf(this.dir, id);
    return join(this.dir, `.${id}.part`);
  }

  /** Encrypts `body` into a file that `commit` makes the item's, refusing it past `maxBytes`. */
  async write(
    id: string,
    body: AsyncIterable<Uint8Array>,
    maxBytes: number,
  ): Promise<Written> {
    assertItemId(id);
    if (this.r2) return this.writeToR2(id, body, maxBytes);
    return this.writeToDisk(id, body, maxBytes);
  }

  private async writeToR2(
    id: string,
    body: AsyncIterable<Uint8Array>,
    maxBytes: number,
  ): Promise<Written> {
    const r2 = this.r2;
    if (!r2) throw new Error("No R2 client is configured");
    const hash = createHash("sha256");
    const nonce = randomBytes(NONCE_BYTES);
    const cipher = createCipheriv("aes-256-gcm", this.keyFor(id), nonce);
    const out: Buffer[] = [VERSION, nonce];
    let size = 0;
    for await (const chunk of body) {
      size += chunk.byteLength;
      if (size > maxBytes)
        throw new ApiFailure(
          413,
          "payload_too_large",
          `A stashed file is limited to ${maxBytes} bytes.`,
        );
      hash.update(chunk);
      const encrypted = cipher.update(chunk);
      if (encrypted.length > 0) out.push(encrypted);
    }
    const final = cipher.final();
    if (final.length > 0) out.push(final);
    out.push(cipher.getAuthTag());
    await r2.put(stashObjectKey(id), Buffer.concat(out), {
      contentType: "application/octet-stream",
    });
    return { size, sha256: hash.digest("hex") };
  }

  private async writeToDisk(
    id: string,
    body: AsyncIterable<Uint8Array>,
    maxBytes: number,
  ): Promise<Written> {
    const part = this.partOf(id);
    const file = await open(part, "wx");
    const hash = createHash("sha256");
    const nonce = randomBytes(NONCE_BYTES);
    const cipher = createCipheriv("aes-256-gcm", this.keyFor(id), nonce);
    let size = 0;
    try {
      // The backup reads stashed files through the folder's group, which the process's umask hides.
      await file.chmod(0o640);
      await file.write(Buffer.concat([VERSION, nonce]));
      for await (const chunk of body) {
        size += chunk.byteLength;
        if (size > maxBytes)
          throw new ApiFailure(
            413,
            "payload_too_large",
            `A stashed file is limited to ${maxBytes} bytes.`,
          );
        hash.update(chunk);
        await file.write(cipher.update(chunk));
      }
      await file.write(Buffer.concat([cipher.final(), cipher.getAuthTag()]));
      await file.datasync();
    } catch (error) {
      await file.close();
      await rm(part, { force: true });
      throw error;
    }
    await file.close();
    return { size, sha256: hash.digest("hex") };
  }

  async commit(id: string): Promise<void> {
    assertItemId(id);
    if (this.r2) return;
    if (!this.dir) return;
    await rename(this.partOf(id), pathOf(this.dir, id));
  }

  async discard(id: string): Promise<void> {
    assertItemId(id);
    if (this.r2) {
      await this.r2.delete(stashObjectKey(id));
      return;
    }
    if (!this.dir) return;
    await rm(this.partOf(id), { force: true });
  }

  /**
   * Stores an already client-side sealed shared page. When R2 is configured, writes the raw sealed
   * text to `pages/<id>` so viewers download straight from R2 without API bandwidth or decryption.
   */
  async writeSealedPage(
    id: string,
    body: AsyncIterable<Uint8Array>,
    maxBytes: number,
  ): Promise<Written> {
    assertItemId(id);
    if (!this.r2) return this.writeToDisk(id, body, maxBytes);
    const hash = createHash("sha256");
    const chunks: Buffer[] = [];
    let size = 0;
    for await (const chunk of body) {
      size += chunk.byteLength;
      if (size > maxBytes)
        throw new ApiFailure(
          413,
          "payload_too_large",
          `A sealed page is limited to ${maxBytes} bytes.`,
        );
      hash.update(chunk);
      chunks.push(Buffer.from(chunk));
    }
    await this.r2.put(pageObjectKey(id), Buffer.concat(chunks), {
      contentType: "text/plain; charset=utf-8",
      cacheControl: "private, no-store",
    });
    return { size, sha256: hash.digest("hex") };
  }

  async commitSealedPage(id: string): Promise<void> {
    if (this.r2) return;
    await this.commit(id);
  }

  async discardSealedPage(id: string): Promise<void> {
    assertItemId(id);
    if (this.r2) {
      await this.r2.delete(pageObjectKey(id));
      return;
    }
    await this.discard(id);
  }

  get hasR2(): boolean {
    return this.r2 !== null;
  }

  presignPagePut(
    id: string,
    contentLength: number,
    contentType: string,
    expiresSeconds: number,
  ): string | null {
    assertItemId(id);
    if (!this.r2) return null;
    return this.r2.presignPut(pageObjectKey(id), {
      expiresSeconds,
      contentLength,
      contentType,
    });
  }

  presignPageAssetPut(
    id: string,
    assetId: string,
    contentLength: number,
    contentType: string,
    expiresSeconds: number,
  ): string | null {
    if (!this.r2) return null;
    return this.r2.presignPut(pageAssetObjectKey(id, assetId), {
      expiresSeconds,
      contentLength,
      contentType,
    });
  }

  presignPageAssetGet(
    id: string,
    assetId: string,
    expiresSeconds = PAGE_PRESIGN_SECONDS,
    options?: { responseCacheControl?: string },
  ): string | null {
    if (!this.r2) return null;
    return this.r2.presignGet(pageAssetObjectKey(id, assetId), {
      expiresSeconds,
      ...(options?.responseCacheControl
        ? { responseCacheControl: options.responseCacheControl }
        : {}),
    });
  }

  async headPageObject(id: string): Promise<R2Head | null> {
    assertItemId(id);
    if (!this.r2) return null;
    return this.r2.head(pageObjectKey(id));
  }

  async headPageAsset(id: string, assetId: string): Promise<R2Head | null> {
    if (!this.r2) return null;
    return this.r2.head(pageAssetObjectKey(id, assetId));
  }

  /**
   * Returns a short-lived presigned GET URL for a client-sealed page when the bucket supports
   * direct browser fetches (e.g. Cloudflare R2 with CORS), or null to stream through the API.
   */
  async sealedPageUrl(
    id: string,
    expiresSeconds = PAGE_PRESIGN_SECONDS,
    options?: { responseCacheControl?: string },
  ): Promise<string | null> {
    assertItemId(id);
    if (!this.r2 || !this.r2.directBrowserReads) return null;
    if (this.dir) {
      const local = await stat(pathOf(this.dir, id)).catch(() => null);
      if (local?.isFile()) return null;
    }
    return this.r2.presignGet(pageObjectKey(id), {
      expiresSeconds,
      ...(options?.responseCacheControl
        ? { responseCacheControl: options.responseCacheControl }
        : {}),
    });
  }

  /** Reads a client-sealed page stream directly from object storage if present, else falls back to `read`. */
  async readSealedPage(
    id: string,
    log: Logger,
    signal?: AbortSignal,
  ): Promise<ReadableStream | null> {
    assertItemId(id);
    if (signal?.aborted) return null;
    if (this.r2) {
      try {
        const direct = await this.r2.get(pageObjectKey(id), undefined, signal);
        if (direct) return direct.body;
      } catch (error) {
        if (signal?.aborted) return null;
        throw error;
      }
    }
    if (!this.key) return null;
    return this.read(id, log, signal);
  }

  /** Streams a chunked-AEAD page asset object from S3/R2, with optional byte-range support. */
  async readPageAsset(
    id: string,
    assetId: string,
    range?: { start: number; end?: number },
    signal?: AbortSignal,
  ): Promise<R2Object | null> {
    if (!this.r2 || signal?.aborted) return null;
    try {
      return await this.r2.get(pageAssetObjectKey(id, assetId), range, signal);
    } catch (error) {
      if (signal?.aborted) return null;
      throw error;
    }
  }

  /** The item's file, decrypted as it is read; null when there is none. A tampered file fails the stream at its end. */
  async read(
    id: string,
    log: Logger,
    signal?: AbortSignal,
  ): Promise<ReadableStream | null> {
    assertItemId(id);
    if (signal?.aborted) return null;
    if (this.r2) {
      let obj: R2Object | null;
      try {
        obj = await this.r2.get(stashObjectKey(id), undefined, signal);
      } catch (error) {
        if (signal?.aborted) return null;
        throw error;
      }
      if (obj) {
        const source = Readable.fromWeb(
          obj.body as unknown as WebReadableStream<Uint8Array>,
        );
        return decryptedWebStream(
          id,
          source,
          decryptStream(id, this.keyFor(id)),
          log,
          signal,
        );
      }
      if (!this.dir) return null;
    }
    return this.readFromDisk(id, log, signal);
  }

  private async readFromDisk(
    id: string,
    log: Logger,
    signal?: AbortSignal,
  ): Promise<ReadableStream | null> {
    if (!this.dir || signal?.aborted) return null;
    const file = await open(pathOf(this.dir, id), "r").catch(
      (error: NodeJS.ErrnoException) => {
        if (error.code === "ENOENT") return null;
        throw error;
      },
    );
    if (!file) return null;
    try {
      const { size } = await file.stat();
      const length = size - HEADER_BYTES - TAG_BYTES;
      if (length < 0) throw new Error(`stash file ${id} is cut short`);
      const header = Buffer.alloc(HEADER_BYTES);
      const tag = Buffer.alloc(TAG_BYTES);
      await file.read(header, 0, HEADER_BYTES, 0);
      await file.read(tag, 0, TAG_BYTES, size - TAG_BYTES);
      if (header[0] !== VERSION[0])
        throw new Error(`stash file ${id} has an unknown version`);
      if (signal?.aborted) {
        await file.close();
        return null;
      }
      const decipher = createDecipheriv(
        "aes-256-gcm",
        this.keyFor(id),
        header.subarray(VERSION.length),
      );
      decipher.setAuthTag(tag);
      const source =
        length > 0
          ? file.createReadStream({
              start: HEADER_BYTES,
              end: HEADER_BYTES + length - 1,
            })
          : Readable.from([]);
      if (length === 0) await file.close();
      return decryptedWebStream(id, source, decipher, log, signal);
    } catch (error) {
      await file.close();
      throw error;
    }
  }
}

/** Whether every id's file decrypts whole, as a backup is checked; logs each that does not. */
export async function checkStashFiles(
  files: StashFiles,
  ids: readonly string[],
  log: Logger,
): Promise<boolean> {
  let whole = true;
  for (const id of ids) {
    try {
      const stream = await files.read(id, log);
      if (!stream) throw new Error("the file is missing");
      for await (const _ of stream);
    } catch (error) {
      log.error({ err: error, id }, "a stashed file does not decrypt");
      whole = false;
    }
  }
  return whole;
}

export async function removeStashFiles(
  target: string | StashTarget,
  ids: readonly string[],
): Promise<void> {
  if (ids.length === 0) return;
  const { dir, r2 } = normalizeTarget(target);
  const valid = ids.map(assertItemId);
  await Promise.all([
    r2 ? r2.deleteMany(valid.map(stashObjectKey)) : Promise.resolve(),
    dir
      ? Promise.all(valid.map((id) => rm(pathOf(dir, id), { force: true })))
      : Promise.resolve(),
  ]);
}

export async function removePageFiles(
  target: string | StashTarget,
  ids: readonly string[],
): Promise<void> {
  if (ids.length === 0) return;
  const { dir, r2 } = normalizeTarget(target);
  const valid = ids.map(assertItemId);
  const r2Delete = async () => {
    if (!r2) return;
    const assetLists = await Promise.all(
      valid.map((id) => r2.list(`${PAGES_PREFIX}${id}/`)),
    );
    const keys = [
      ...valid.map(pageObjectKey),
      ...valid.map(stashObjectKey),
      ...assetLists.flatMap((list) => list.map((obj) => obj.key)),
    ];
    await r2.deleteMany(keys);
  };
  await Promise.all([
    r2Delete(),
    dir
      ? Promise.all(valid.map((id) => rm(pathOf(dir, id), { force: true })))
      : Promise.resolve(),
  ]);
}

/**
 * Deletes files no item holds any more: those of items deleted while their file was being
 * removed, of purged accounts, and uploads that never finished.
 */
export async function sweepStashFiles(
  target: string | StashTarget,
  held: (ids: string[]) => Promise<Set<string>>,
  log: Logger,
): Promise<number> {
  const { dir, r2 } = normalizeTarget(target);
  const cutoff = Date.now() - SWEEP_GRACE_MS;
  let swept = 0;

  if (dir) {
    const names = await readdir(dir).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return [];
      throw error;
    });
    const old = async (name: string) =>
      (await stat(join(dir, name)).catch(() => null))?.mtimeMs ?? Infinity;
    const stale: string[] = [];
    const candidates: string[] = [];
    for (const name of names) {
      if (PART.test(name)) {
        if ((await old(name)) < cutoff) stale.push(name);
      } else if (ITEM_ID.test(name)) candidates.push(name);
    }
    for (let start = 0; start < candidates.length; start += 1_000) {
      const batch = candidates.slice(start, start + 1_000);
      const kept = await held(batch);
      for (const id of batch)
        if (!kept.has(id) && (await old(id)) < cutoff) stale.push(id);
    }
    await Promise.all(
      stale.map((name) => rm(join(dir, name), { force: true })),
    );
    swept += stale.length;
  }

  if (r2) {
    for (const prefix of [STASH_PREFIX, PAGES_PREFIX]) {
      const listed = await r2.list(prefix);
      const candidates: Array<{ id: string; key: string; mtime: number }> = [];
      for (const obj of listed) {
        if (!obj.key.startsWith(prefix)) continue;
        const rest = obj.key.slice(prefix.length);
        const id = prefix === PAGES_PREFIX ? (rest.split("/")[0] ?? "") : rest;
        if (ITEM_ID.test(id))
          candidates.push({ id, key: obj.key, mtime: obj.lastModifiedMs });
      }
      const staleKeys: string[] = [];
      for (let start = 0; start < candidates.length; start += 1_000) {
        const batch = candidates.slice(start, start + 1_000);
        const uniqueIds = [...new Set(batch.map((item) => item.id))];
        const kept = await held(uniqueIds);
        for (const item of batch) {
          if (!kept.has(item.id) && item.mtime < cutoff)
            staleKeys.push(item.key);
        }
      }
      if (staleKeys.length) {
        await r2.deleteMany(staleKeys);
        swept += staleKeys.length;
      }
    }
  }

  if (swept) log.info({ files: swept }, "swept stashed files");
  return swept;
}
