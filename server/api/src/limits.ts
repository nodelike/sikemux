import { isIPv6 } from "node:net";
import type { Context, MiddlewareHandler } from "hono";

import type { AuthEnv } from "./auth.ts";

import { ApiFailure, type Env } from "./http.ts";

/**
 * Counts requests per key in fixed windows (one minute by default), in this process's memory.
 * One API process serves every request, so this is exact; with more processes it becomes a
 * limit per process.
 */
export class RateLimiter {
  private readonly windows = new Map<
    string,
    { until: number; count: number }
  >();
  private readonly now: () => number;

  constructor(now: () => number = Date.now) {
    this.now = now;
  }

  allow(key: string, max: number, windowMs = 60_000): boolean {
    const now = this.now();
    const window = this.windows.get(key);
    if (!window || now >= window.until) {
      if (this.windows.size > 50_000) this.sweep(now);
      this.windows.set(key, { until: now + windowMs, count: 1 });
      return 1 <= max;
    }
    window.count += 1;
    return window.count <= max;
  }

  /** Whether `key` is already past its limit, without counting this as another try. */
  exceeded(key: string, max: number): boolean {
    const window = this.windows.get(key);
    return (
      window !== undefined && this.now() < window.until && window.count >= max
    );
  }

  /** Remaining seconds until `key`'s active window resets, or `fallbackSeconds` if none. */
  retryAfterSeconds(key: string, fallbackSeconds = 60): number {
    const window = this.windows.get(key);
    if (!window) return fallbackSeconds;
    const remainingMs = window.until - this.now();
    if (remainingMs <= 0) return fallbackSeconds;
    return Math.max(1, Math.ceil(remainingMs / 1000));
  }

  private sweep(now: number) {
    for (const [key, window] of this.windows) {
      if (now >= window.until) this.windows.delete(key);
    }
  }
}

export function limit<E extends Env>(
  limiter: RateLimiter,
  name: string,
  perMinute: number,
  keyOf: (c: Parameters<MiddlewareHandler<E>>[0]) => string,
): MiddlewareHandler<E> {
  return async (c, next) => {
    if (!limiter.allow(`${name}:${keyOf(c)}`, perMinute)) {
      c.header("retry-after", "60");
      throw new ApiFailure(
        429,
        "rate_limited",
        "Too many requests; try again in a minute.",
      );
    }
    await next();
  };
}

export function perUser(
  limiter: RateLimiter,
  name: string,
  perMinute: number,
): MiddlewareHandler<AuthEnv> {
  return limit<AuthEnv>(
    limiter,
    name,
    perMinute,
    (c) => c.get("identity").userId,
  );
}

/**
 * An IPv6 address's /64: one home or server is handed a whole /64, so counting each address
 * alone would let it rotate past every limit.
 */
function sharedNetwork(address: string): string {
  const bare = address.split("%")[0] ?? address;
  if (!isIPv6(bare)) return address;
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(bare);
  if (mapped?.[1]) return mapped[1];
  const [head = "", tail] = bare.split("::");
  const left = head ? head.split(":") : [];
  const right = tail ? tail.split(":") : [];
  const width = (groups: string[]) =>
    groups.reduce((n, group) => n + (group.includes(".") ? 2 : 1), 0);
  const zeros = Array<string>(8 - width(left) - width(right)).fill("0");
  const prefix = [...left, ...zeros, ...right]
    .slice(0, 4)
    .map((group) => parseInt(group, 16).toString(16));
  return `${prefix.join(":")}::/64`;
}

function forwardedAddress(
  forwardedFor: string | string[] | undefined,
): string | undefined {
  const header = Array.isArray(forwardedFor) ? forwardedFor[0] : forwardedFor;
  return header?.split(",")[0]?.trim() || undefined;
}

/** The caller's address as Caddy saw it, so one phone's requests count together. */
export function addressOf(
  forwardedFor: string | string[] | undefined,
  socketAddress?: string,
): string {
  const address = forwardedAddress(forwardedFor) ?? socketAddress;
  return address ? sharedNetwork(address) : "local";
}

export function clientAddress(c: Context): string {
  return addressOf(c.req.header("x-forwarded-for"));
}

/** The caller's own address, to show the person; null when the request did not come through Caddy. */
export function callerAddress(c: Context): string | null {
  return forwardedAddress(c.req.header("x-forwarded-for")) ?? null;
}
