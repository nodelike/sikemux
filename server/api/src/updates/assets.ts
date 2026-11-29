import { Hono } from "hono";

import { notFound, type Env } from "../http.ts";
import { clientAddress, limit, type RateLimiter } from "../limits.ts";
import type { R2Client } from "../storage/r2.ts";

const SHA256_HEX = /^[0-9a-f]{64}$/;
const MAX_KNOWN_ASSETS = 4_096;
const PRESIGN_SECONDS = 300;

export function updateAssetKey(hex: string): string {
  return `updates/assets/${hex}`;
}

/**
 * Serves immutable content-addressed Expo OTA assets from Cloudflare R2 by redirecting phones
 * straight to R2 (public CDN URL when configured, otherwise a short-lived presigned GET URL).
 * Assets are immutable once uploaded, so existence checks are cached in a small bounded set.
 */
export function updateAssetRoutes(r2: R2Client | null, limiter: RateLimiter) {
  const known = new Set<string>();
  const remember = (hex: string) => {
    if (known.size >= MAX_KNOWN_ASSETS) {
      const oldest = known.values().next().value;
      if (oldest !== undefined) known.delete(oldest);
    }
    known.add(hex);
  };

  return new Hono<Env>().get(
    "/assets/:hex",
    limit<Env>(limiter, "update-asset", 300, clientAddress),
    async (c) => {
      const hex = c.req.param("hex") ?? "";
      if (!SHA256_HEX.test(hex) || !r2)
        throw notFound("No update asset has that hash.");
      const key = updateAssetKey(hex);
      if (!known.has(hex)) {
        const meta = await r2.head(key);
        if (!meta) throw notFound("No update asset has that hash.");
        remember(hex);
      }
      const publicUrl = r2.publicUrl(key);
      if (publicUrl) {
        c.header("cache-control", "public, max-age=31536000, immutable");
        return c.redirect(publicUrl, 302);
      }
      c.header("cache-control", `private, max-age=${PRESIGN_SECONDS - 60}`);
      return c.redirect(
        r2.presignGet(key, { expiresSeconds: PRESIGN_SECONDS }),
        302,
      );
    },
  );
}
