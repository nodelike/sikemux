import { createHash, timingSafeEqual } from "node:crypto";
import { Hono } from "hono";
import type { Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { ServerExtension } from "../extension.ts";
import type { Env } from "../http.ts";
import type { AccountWatcher } from "../live/listener.ts";
import { standingDevices } from "../devices/standing.ts";

/** The header iroh-relay names the connecting device in. */
const ENDPOINT_HEADER = "x-iroh-nodeid";
const REMEMBER_MS = 60_000;
const MAX_REMEMBERED = 50_000;

function sameSecret(given: string, expected: string): boolean {
  const digest = (text: string) => createHash("sha256").update(text).digest();
  return timingSafeEqual(digest(given), digest(expected));
}

/**
 * Which devices may use the relay. A yes is remembered for a minute, so a device reconnecting
 * costs no query, and is forgotten as soon as its account changes.
 */
export class RelayAccess implements AccountWatcher {
  private readonly allowed = new Map<
    string,
    { userId: string; until: number }
  >();
  private readonly byUser = new Map<string, Set<string>>();
  private readonly db: Kysely<Tables>;
  private readonly now: () => number;
  private readonly extension: ServerExtension | undefined;

  constructor(
    db: Kysely<Tables>,
    now: () => number = Date.now,
    extension?: ServerExtension,
  ) {
    this.db = db;
    this.now = now;
    this.extension = extension;
  }

  async allows(key: string): Promise<boolean> {
    const now = this.now();
    const remembered = this.allowed.get(key);
    if (remembered && remembered.until > now) return true;
    const device = await standingDevices(this.db)
      .select(["devices.user_id", "devices.role"])
      .where("devices.key", "=", key)
      .executeTakeFirst();
    if (!device) {
      this.remove(key);
      return false;
    }
    if (this.extension?.isDeviceStanding) {
      const standing = await this.extension.isDeviceStanding(this.db, {
        userId: device.user_id,
        key,
        role: device.role,
      });
      if (!standing.standing) {
        this.remove(key);
        return false;
      }
    }
    if (this.allowed.size >= MAX_REMEMBERED) this.sweep(now);
    this.remember(key, device.user_id, now + REMEMBER_MS);
    return true;
  }

  changed(userId: string) {
    const keys = this.byUser.get(userId);
    if (!keys) return;
    for (const key of keys) this.allowed.delete(key);
    this.byUser.delete(userId);
  }

  missed() {
    this.allowed.clear();
    this.byUser.clear();
  }

  private remember(key: string, userId: string, until: number) {
    if (this.allowed.has(key)) this.remove(key);
    this.allowed.set(key, { userId, until });
    let keys = this.byUser.get(userId);
    if (!keys) {
      keys = new Set();
      this.byUser.set(userId, keys);
    }
    keys.add(key);
  }

  private remove(key: string) {
    const entry = this.allowed.get(key);
    if (!entry) return;
    this.allowed.delete(key);
    const keys = this.byUser.get(entry.userId);
    keys?.delete(key);
    if (keys?.size === 0) this.byUser.delete(entry.userId);
  }

  private sweep(now: number) {
    for (const [key, entry] of this.allowed)
      if (entry.until <= now) this.remove(key);
    if (this.allowed.size >= MAX_REMEMBERED) this.missed();
  }
}

/**
 * POST /internal/relay-access, which relay.sikemux.com asks before it carries a device's
 * traffic: only devices on an account that stands may use it. Caddy keeps /internal off the
 * internet, and the relay proves itself with the token both are given.
 */
export function relayAccessRoutes(access: RelayAccess, token: string | null) {
  return new Hono<Env>().post("/relay-access", async (c) => {
    const bearer = /^Bearer\s+(\S+)$/i.exec(
      c.req.header("authorization") ?? "",
    );
    if (!token || !bearer?.[1] || !sameSecret(bearer[1], token))
      return c.text("false", 401);
    const endpoint = c.req.header(ENDPOINT_HEADER) ?? "";
    if (!/^[0-9a-f]{64}$/.test(endpoint)) return c.text("false", 403);
    return (await access.allows(endpoint))
      ? c.text("true")
      : c.text("false", 403);
  });
}
