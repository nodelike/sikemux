import { Hono } from "hono";

import type { Env } from "../http.ts";
import { clientAddress, limit, type RateLimiter } from "../limits.ts";

const RESPONSE_HEADERS = {
  "expo-protocol-version": "1",
  "expo-sfv-version": "0",
  "cache-control": "public, max-age=60, s-maxage=60",
  vary: "expo-protocol-version, expo-platform, expo-runtime-version, expo-channel-name",
};

// phone-compat: 0.2.0
export function updateRoutes(limiter: RateLimiter) {
  return new Hono<Env>().get(
    "/manifest",
    limit<Env>(limiter, "manifest", 120, clientAddress),
    (c) => {
      for (const [name, value] of Object.entries(RESPONSE_HEADERS))
        c.header(name, value);
      return c.body(null, 204);
    },
  );
}
