import { randomBytes } from "node:crypto";
import { Hono } from "hono";
import type { Kysely } from "kysely";

import type { Database, Tables } from "../db.ts";
import { badRequest, type Env } from "../http.ts";
import { clientAddress, limit, type RateLimiter } from "../limits.ts";
import {
  CHANNELS,
  isChannel,
  isPlatform,
  PLATFORMS,
  RUNTIME_VERSION,
} from "./update.ts";

const MANIFEST_TTL_MS = 60_000;
const MANIFEST_CACHE_MAX = 1_000;

const RESPONSE_HEADERS = {
  "expo-protocol-version": "1",
  "expo-sfv-version": "0",
  "cache-control": "public, max-age=60, s-maxage=60",
  vary: "expo-protocol-version, expo-platform, expo-runtime-version, expo-channel-name",
};

type CachedManifest =
  | { body: Uint8Array<ArrayBuffer>; contentType: string; expiresAt: number }
  | { body: null; expiresAt: number };

const manifestCaches = new WeakMap<
  Kysely<Tables>,
  Map<string, CachedManifest>
>();

function cacheFor(db: Kysely<Tables>): Map<string, CachedManifest> {
  let cache = manifestCaches.get(db);
  if (!cache) {
    cache = new Map();
    manifestCaches.set(db, cache);
  }
  return cache;
}

export function invalidateManifestCache(db: Kysely<Tables>) {
  manifestCaches.get(db)?.clear();
}

/**
 * Expo's update protocol, version 1. Phones send headers, not JSON, so it sits outside /v1. Each
 * channel serves the update put on it last.
 */
export function updateRoutes({ db }: Database, limiter: RateLimiter) {
  const cache = cacheFor(db);
  return new Hono<Env>().get(
    "/manifest",
    limit<Env>(limiter, "manifest", 120, clientAddress),
    async (c) => {
      const protocolVersion = c.req.header("expo-protocol-version");
      const platform = c.req.header("expo-platform");
      const runtimeVersion = c.req.header("expo-runtime-version");
      const channel = c.req.header("expo-channel-name");
      if (protocolVersion !== "1")
        throw badRequest("expo-protocol-version must be 1.");
      if (!isPlatform(platform))
        throw badRequest(`expo-platform is one of ${PLATFORMS.join(", ")}.`);
      if (!runtimeVersion || !RUNTIME_VERSION.test(runtimeVersion))
        throw badRequest("expo-runtime-version is missing or malformed.");
      if (!isChannel(channel))
        throw badRequest(`expo-channel-name is one of ${CHANNELS.join(", ")}.`);

      for (const [name, value] of Object.entries(RESPONSE_HEADERS))
        c.header(name, value);

      const cacheKey = `${platform}\0${runtimeVersion}\0${channel}`;
      const now = Date.now();
      let cached = cache.get(cacheKey);
      if (cached && cached.expiresAt <= now) {
        cache.delete(cacheKey);
        cached = undefined;
      }
      if (!cached) {
        const update = await db
          .selectFrom("updates")
          .innerJoin(
            "update_channels",
            "update_channels.update_id",
            "updates.id",
          )
          .select(["updates.manifest", "updates.signature"])
          .where("updates.platform", "=", platform)
          .where("updates.runtime_version", "=", runtimeVersion)
          .where("update_channels.channel", "=", channel)
          .where("update_channels.withdrawn_at", "is", null)
          .orderBy("update_channels.assigned_at", "desc")
          .limit(1)
          .executeTakeFirst();

        const expiresAt = Date.now() + MANIFEST_TTL_MS;
        if (!update) {
          cached = { body: null, expiresAt };
        } else {
          const boundary = boundaryFor(update.manifest);
          const head = Buffer.from(
            [
              `--${boundary}`,
              "content-type: application/json; charset=utf-8",
              `content-disposition: form-data; name="manifest"`,
              `expo-signature: sig="${update.signature}", keyid="main", alg="rsa-v1_5-sha256"`,
              "",
              "",
            ].join("\r\n"),
          );
          const tail = Buffer.from(`\r\n--${boundary}--\r\n`);
          cached = {
            body: new Uint8Array(Buffer.concat([head, update.manifest, tail])),
            contentType: `multipart/mixed; boundary=${boundary}`,
            expiresAt,
          };
        }
        if (cache.size >= MANIFEST_CACHE_MAX) {
          for (const [key, entry] of cache)
            if (entry.expiresAt <= now) cache.delete(key);
          if (cache.size >= MANIFEST_CACHE_MAX) {
            const oldest = cache.keys().next().value;
            if (oldest !== undefined) cache.delete(oldest);
          }
        }
        cache.set(cacheKey, cached);
      }

      // Protocol 1 reads an empty 204 as "nothing new", which needs no signature.
      if (cached.body === null) return c.body(null, 204);
      c.header("content-type", cached.contentType);
      return c.body(cached.body);
    },
  );
}

function boundaryFor(body: Buffer): string {
  for (;;) {
    const boundary = `sikemux-${randomBytes(16).toString("hex")}`;
    if (!body.includes(boundary)) return boundary;
  }
}
