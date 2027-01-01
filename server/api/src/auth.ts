import {
  createRemoteJWKSet,
  errors,
  jwtVerify,
  type JWTVerifyGetKey,
} from "jose";
import type { Context, MiddlewareHandler } from "hono";
import { sql, type Kysely, type Transaction } from "kysely";

import type { Tables } from "./db.ts";
import { bodySha256, requestMessage, signedBy } from "./devices/signature.ts";
import {
  ApiFailure,
  badRequest,
  forbidden,
  unauthorized,
  type Env,
} from "./http.ts";
import { standingDevices } from "./devices/standing.ts";
import type { AccountWatcher } from "./live/listener.ts";
import type { Logger } from "./log.ts";
import { reportAs } from "./sentry.ts";

const STANDING_CACHE_TTL_MS = 30_000;
const STANDING_CACHE_MAX = 50_000;

export class StandingCache implements AccountWatcher {
  private readonly entries = new Map<
    string,
    { userId: string; until: number }
  >();
  private readonly byUser = new Map<string, Set<string>>();
  private readonly now: () => number;
  private readonly ttlMs: number;
  private readonly maxEntries: number;

  constructor({
    now = Date.now,
    ttlMs = STANDING_CACHE_TTL_MS,
    maxEntries = STANDING_CACHE_MAX,
  }: {
    now?: () => number;
    ttlMs?: number;
    maxEntries?: number;
  } = {}) {
    this.now = now;
    this.ttlMs = ttlMs;
    this.maxEntries = maxEntries;
  }

  has(key: string): boolean {
    const entry = this.entries.get(key);
    if (!entry) return false;
    if (entry.until > this.now()) return true;
    this.remove(key);
    return false;
  }

  remember(userId: string, key: string) {
    const now = this.now();
    if (this.entries.has(key)) this.remove(key);
    if (this.entries.size >= this.maxEntries) this.sweep(now);
    this.entries.set(key, { userId, until: now + this.ttlMs });
    let keys = this.byUser.get(userId);
    if (!keys) {
      keys = new Set();
      this.byUser.set(userId, keys);
    }
    keys.add(key);
  }

  changed(userId: string) {
    const keys = this.byUser.get(userId);
    if (!keys) return;
    for (const key of keys) this.entries.delete(key);
    this.byUser.delete(userId);
  }

  missed() {
    this.entries.clear();
    this.byUser.clear();
  }

  private remove(key: string) {
    const entry = this.entries.get(key);
    if (!entry) return;
    this.entries.delete(key);
    const keys = this.byUser.get(entry.userId);
    keys?.delete(key);
    if (keys?.size === 0) this.byUser.delete(entry.userId);
  }

  private sweep(now: number) {
    for (const [key, entry] of this.entries)
      if (entry.until <= now) this.remove(key);
    if (this.entries.size >= this.maxEntries) this.missed();
  }
}

const standingCaches = new WeakMap<Kysely<Tables>, StandingCache>();

export function attachStandingCache(db: Kysely<Tables>, cache: StandingCache) {
  standingCaches.set(db, cache);
}

/** Evicts cached standing for `userId` on the `StandingCache` attached to `db`, if any. */
export function invalidateStandingCache(db: Kysely<Tables>, userId: string) {
  standingCaches.get(db)?.changed(userId);
}

export interface Identity {
  userId: string;
  /**
   * "session" for Clerk session tokens from the phone and the web app, "mac" for the Mac app's
   * OAuth tokens, "host" for a request a host on the account signed with its key, "device" for
   * one a phone on the account signed with its key.
   */
  via: "session" | "mac" | "host" | "device";
  /** The host or phone that signed the request. */
  deviceKey?: string;
  /** When Clerk issued a Mac app's OAuth token. */
  issuedAt?: Date;
  /** The Clerk session a session token belongs to. */
  sessionId?: string;
  /** The browser origin a session token was issued to; native apps have none. */
  origin?: string;
  /** Minutes since the person last proved their first factor, from Clerk's `fva` claim. */
  factorAgeMinutes?: number;
  expiresAt: Date;
}

export interface Verifier {
  verify(token: string): Promise<Identity>;
}

interface VerifierOptions {
  issuer: string;
  macClientId: string;
  /** Browser origins a session token may come from. Native apps send none. */
  authorizedParties: string[];
  keys?: JWTVerifyGetKey;
}

const OAUTH_TYPES = new Set(["at+jwt", "application/at+jwt"]);
const DEFAULT_APP_HOST = "app.sikemux.com";

/** Extracts the web app host from `appOrigin`, falling back to `app.sikemux.com` when unset. */
export function appHostOf(appOrigin?: string | null): string {
  if (!appOrigin) return DEFAULT_APP_HOST;
  const parsed = URL.parse(appOrigin.trim());
  if (!parsed || (parsed.protocol !== "http:" && parsed.protocol !== "https:"))
    return DEFAULT_APP_HOST;
  return parsed.host || DEFAULT_APP_HOST;
}

/** Refuses a sign-in to an account that was deleted but can still be restored. */
export function accountDeleted(appOrigin?: string): ApiFailure {
  return unauthorized(
    `This account was deleted. Sign in to the phone app or ${appHostOf(appOrigin)} to restore it.`,
  );
}

/**
 * Makes sure the account has its row and still stands, and holds the row until the transaction
 * ends, so a deletion or a fold waits for this write and never misses what it adds.
 * `exclusive` also holds out other writes to the same account.
 */
export async function holdStanding(
  trx: Transaction<Tables>,
  userId: string,
  {
    exclusive = false,
    appOrigin,
  }: { exclusive?: boolean; appOrigin?: string | undefined } = {},
): Promise<void> {
  await trx
    .insertInto("users")
    .values({ id: userId })
    .onConflict((oc) => oc.column("id").doNothing())
    .execute();
  const query = trx
    .selectFrom("users")
    .select(["deleted_at", "frozen_at"])
    .where("id", "=", userId);
  const user = await (
    exclusive ? query.forUpdate() : query.forShare()
  ).executeTakeFirstOrThrow();
  if (user.deleted_at) throw accountDeleted(appOrigin);
  if (user.frozen_at) throw accountFrozen();
}

/**
 * Checks Clerk's tokens against the instance's public keys, without calling Clerk. Session
 * tokens come from the phone and the web app; OAuth access tokens come only from the Mac app.
 */
export function clerkVerifier(options: VerifierOptions): Verifier {
  const keys =
    options.keys ??
    createRemoteJWKSet(new URL("/.well-known/jwks.json", options.issuer));
  return {
    async verify(token) {
      let verified;
      try {
        verified = await jwtVerify(token, keys, {
          issuer: options.issuer,
          algorithms: ["RS256"],
          clockTolerance: 5,
        });
      } catch (error) {
        if (error instanceof errors.JWTExpired)
          throw unauthorized("The sign-in token has expired.");
        if (error instanceof errors.JOSEError)
          throw unauthorized("The sign-in token is not valid.");
        throw error;
      }
      const { payload, protectedHeader } = verified;
      if (typeof payload.sub !== "string" || !payload.sub.startsWith("user_")) {
        throw unauthorized("The sign-in token is not for a user.");
      }
      if (OAUTH_TYPES.has(protectedHeader.typ ?? "")) {
        if (payload.client_id !== options.macClientId) {
          throw unauthorized("The sign-in token was issued to another app.");
        }
        if (typeof payload.iat !== "number")
          throw unauthorized(
            "The sign-in token does not say when it was issued.",
          );
        return {
          userId: payload.sub,
          via: "mac",
          issuedAt: new Date(payload.iat * 1000),
          expiresAt: new Date((payload.exp ?? 0) * 1000),
        };
      }
      if (payload.client_id !== undefined)
        throw unauthorized("The sign-in token is an app's, not a session's.");
      if (typeof payload.sid !== "string")
        throw unauthorized("The sign-in token is not a session token.");
      if (payload.sts === "pending")
        throw unauthorized("The sign-in is not finished.");
      if (
        typeof payload.azp === "string" &&
        !options.authorizedParties.includes(payload.azp)
      ) {
        throw unauthorized("The sign-in token was issued to another site.");
      }
      const identity: Identity = {
        userId: payload.sub,
        via: "session",
        sessionId: payload.sid,
        expiresAt: new Date((payload.exp ?? 0) * 1000),
      };
      if (typeof payload.azp === "string") identity.origin = payload.azp;
      const fva: unknown = payload.fva;
      if (Array.isArray(fva) && typeof fva[0] === "number" && fva[0] >= 0)
        identity.factorAgeMinutes = fva[0];
      return identity;
    },
  };
}

/** How far Clerk's clock may be from ours, when one of its times is held to one of ours. */
export const CLERK_CLOCK_SLACK_MS = 2 * 60_000;

/** Refuses a sign-in to an account frozen because a work address may have let someone take it over. */
export function accountFrozen(): ApiFailure {
  return forbidden(
    "This account is locked for its safety: someone may have signed in to it through a work address. Write to contact@sikemux.com and we'll help you back in.",
  );
}

/** How long Clerk keeps a Mac's sign-in code good for, so a code minted before a session ended can still be traded after it. */
export const MAC_SIGN_IN_CODE_MS = 11 * 60_000;

/**
 * Refuses a token that is still unexpired but no longer stands: its account was deleted or frozen, it
 * belongs to the session of a phone removed from the account or of one the strip ended, or it is
 * a Mac's sign-in made while a session the strip ended was open, or any Mac's while the strip has yet
 * to end one or during `waitAfterEndedSessions`.
 */
export async function checkStanding(
  db: Kysely<Tables>,
  identity: {
    userId: string;
    via: Identity["via"];
    sessionId?: string | undefined;
    issuedAt?: Date | undefined;
    /** The Mac sign-in a host's code was approved under, when a Mac's host approved it. */
    macSignedInAt?: Date | undefined;
  },
  {
    allowDeleted = false,
    appOrigin,
  }: { allowDeleted?: boolean; appOrigin?: string | undefined } = {},
): Promise<void> {
  const macSignedInAt =
    identity.macSignedInAt ??
    (identity.via === "mac" ? identity.issuedAt : undefined);
  const cache =
    identity.via === "session" && macSignedInAt === undefined
      ? standingCaches.get(db)
      : undefined;
  const cacheKey = cache
    ? `${identity.userId}\0${identity.sessionId ?? ""}\0${allowDeleted ? 1 : 0}`
    : undefined;
  if (cache && cacheKey && cache.has(cacheKey)) return;

  const { rows } = await sql<{
    deleted: boolean;
    frozen: boolean;
    removed: boolean;
    ended: boolean;
    ending: boolean;
  }>`
    select
      exists (select 1 from users where id = ${identity.userId} and deleted_at is not null) as deleted,
      exists (select 1 from users where id = ${identity.userId} and frozen_at is not null) as frozen,
      exists (
        select 1 from removed_devices
        where clerk_session_id = ${identity.sessionId ?? null}
          and user_id = ${identity.userId}
          and reason = 'removed'
        union all
        select 1 from ended_sessions
        where session_id = ${identity.sessionId ?? null}
          and user_id = ${identity.userId}
          and cause = 'device_removed'
      ) as removed,
      exists (
        select 1 from ended_sessions
        where user_id = ${identity.userId}
          and cause = 'work_address'
          and (
            session_id = ${identity.sessionId ?? null}
            or ${macSignedInAt ?? null}::timestamptz between made_at - ${`${CLERK_CLOCK_SLACK_MS} milliseconds`}::interval
              and ended_at + ${`${CLERK_CLOCK_SLACK_MS + MAC_SIGN_IN_CODE_MS} milliseconds`}::interval
          )
      ) as ended,
      ${macSignedInAt !== undefined} and exists (
        select 1 from ended_sessions
        where user_id = ${identity.userId} and cause = 'work_address' and ended_at is null
      ) as ending`.execute(db);
  if (rows[0]?.deleted && !allowDeleted) throw accountDeleted(appOrigin);
  if (rows[0]?.frozen) throw accountFrozen();
  if (rows[0]?.removed)
    throw unauthorized("This sign-in was removed from the account.");
  if (identity.via === "mac") await waitAfterEndedSessions(db, identity.userId);
  if (rows[0]?.ended)
    throw unauthorized(
      "This sign-in was ended because it came through a work address. Sign in again with your own.",
    );
  if (rows[0]?.ending)
    throw unauthorized(
      "This account is still being signed out of what a removed work address opened. Try again in a few minutes.",
    );
  if (cache && cacheKey) cache.remember(identity.userId, cacheKey);
}

/**
 * Refuses, until a sign-in code made before it can no longer be traded, while a session the API ended
 * outside the strip may still have made one: a host removal's sign-out or a removed device's session,
 * kept on the device's row or, once the device registers again, on the session's own, from the moment
 * it is recorded until Clerk has ended it and a code's life after.
 */
export async function waitAfterEndedSessions(
  db: Kysely<Tables>,
  userId: string,
): Promise<void> {
  const codeLife = `${MAC_SIGN_IN_CODE_MS} milliseconds`;
  const { rows } = await sql<{ wait_s: number | null }>`
    select ceil(extract(epoch from
      case when bool_or(ended_at is null) then ${codeLife}::interval
      else max(ended_at) + ${codeLife}::interval - now() end
    ))::int as wait_s
    from (
      select done_at as ended_at from host_removal_sign_outs
      where user_id = ${userId}
        and (done_at is null or done_at > now() - ${codeLife}::interval)
      union all
      select clerk_revoked_at from removed_devices
      where user_id = ${userId}
        and reason = 'removed'
        and clerk_session_id is not null
        and (clerk_revoked_at > now() - ${codeLife}::interval
          or clerk_revoked_at is null and clerk_retry_at is not null)
      union all
      select ended_at from ended_sessions
      where user_id = ${userId}
        and cause = 'device_removed'
        and (ended_at is null or ended_at > now() - ${codeLife}::interval)
    ) ended`.execute(db);
  const wait = rows[0]?.wait_s;
  if (wait === null || wait === undefined) return;
  const minutes = Math.max(1, Math.ceil(wait / 60));
  throw new ApiFailure(
    401,
    "unauthorized",
    `This account was just signed out somewhere. Try again in ${minutes} ${minutes === 1 ? "minute" : "minutes"}.`,
    {},
    minutes * 60,
  );
}

export type AuthEnv = Env & {
  Variables: {
    identity: Identity;
    /**
     * Holds a streamed body, by its SHA-256 in hex, to the hash a signed request declared. Does
     * nothing for a bearer token.
     */
    checkBody: (bodySha256: string) => void;
  };
};

/**
 * The ways in a route takes. A Mac's OAuth token is taken by none: the Mac adds its host through
 * /v1/mac-sign-ins and signs its own requests, so removing it from the account cuts it off.
 */
export type SignIn = Exclude<Identity["via"], "mac">;
/** How far a signed request's time may be from the server's. */
const HOST_CLOCK_SECONDS = 60;
const SIGNED_SCHEME =
  /^Sikemux(Host|Device)\s+([0-9a-f]{64})\.(\d{1,12})\.([0-9a-f]{128})$/;

const SIGNERS = {
  Host: { via: "host", role: "host" },
  Device: { via: "device", role: "client" },
} as const;

const REPLAY_CACHE_MAX = 10_000;

/**
 * Shared replay protection for signed host/device requests across pods, using Postgres as the
 * source of truth and a bounded in-memory cache to fast-reject immediate duplicates. Expired rows
 * are removed by `purgeTakenSignatures` from the periodic sweep and `purge` command.
 */
export class SignatureReplayStore {
  private readonly db: Kysely<Tables> | null;
  private readonly seen = new Map<string, number>();
  private readonly maxEntries: number;

  constructor(
    db: Kysely<Tables> | null = null,
    { maxEntries = REPLAY_CACHE_MAX }: { maxEntries?: number } = {},
  ) {
    this.db = db;
    this.maxEntries = maxEntries;
  }

  private remember(signature: string, until: number, now: number) {
    if (this.seen.size >= this.maxEntries) {
      for (const [taken, expires] of this.seen)
        if (expires < now) this.seen.delete(taken);
      while (this.seen.size >= this.maxEntries) {
        const oldest = this.seen.keys().next().value;
        if (oldest === undefined) break;
        this.seen.delete(oldest);
      }
    }
    this.seen.set(signature, until);
  }

  async take(signature: string, until: number): Promise<void> {
    const now = Date.now();
    const cachedUntil = this.seen.get(signature);
    if (cachedUntil !== undefined) {
      if (cachedUntil >= now)
        throw unauthorized("This signed request was already made.");
      this.seen.delete(signature);
    }

    if (this.db) {
      const inserted = await this.db
        .insertInto("auth_taken_signatures")
        .values({ signature, expires_at: new Date(until) })
        .onConflict((oc) => oc.column("signature").doNothing())
        .returning("signature")
        .executeTakeFirst();
      if (!inserted) {
        this.remember(signature, until, now);
        throw unauthorized("This signed request was already made.");
      }
    }

    this.remember(signature, until, now);
  }
}

const replayStores = new WeakMap<Kysely<Tables>, SignatureReplayStore>();

function replayStoreFor(db: Kysely<Tables>): SignatureReplayStore {
  let store = replayStores.get(db);
  if (!store) {
    store = new SignatureReplayStore(db);
    replayStores.set(db, store);
  }
  return store;
}

/** Deletes expired signed-request replay markers from Postgres. */
export async function purgeTakenSignatures(
  db: Kysely<Tables>,
  log: Logger,
): Promise<number> {
  const removed = await db
    .deleteFrom("auth_taken_signatures")
    .where("expires_at", "<=", new Date())
    .executeTakeFirst();
  const count = Number(removed.numDeletedRows);
  if (count > 0)
    log.info({ signatures: count }, "purged expired auth signatures");
  return count;
}

/**
 * Who signed a request with a host's or a phone's key. A streamed body is not read here: the
 * signature covers the SHA-256 the request declares in X-Body-Sha256, and checkBody holds the
 * body to it once the handler has hashed it.
 */
async function signedIdentity(
  c: Context,
  db: Kysely<Tables>,
  [scheme, key, time, signature]: [
    keyof typeof SIGNERS,
    string,
    string,
    string,
  ],
  streamed: boolean,
  replayStore?: SignatureReplayStore,
): Promise<{ identity: Identity; checkBody: (bodySha256: string) => void }> {
  const signer = SIGNERS[scheme];
  const signedAt = Number(time) * 1000;
  if (Math.abs(Date.now() - signedAt) > HOST_CLOCK_SECONDS * 1000)
    throw unauthorized(
      `The request's time is more than a minute from the server's; check this ${signer.via}'s clock.`,
    );
  const declared = streamed ? c.req.header("x-body-sha256") : undefined;
  if (streamed && !/^[0-9a-f]{64}$/.test(declared ?? ""))
    throw badRequest(
      "A signed upload declares its body's SHA-256, in lowercase hex, in X-Body-Sha256.",
    );
  const url = new URL(c.req.url);
  const message = requestMessage(
    signer.via,
    c.req.method,
    url.pathname + url.search,
    time,
    declared ?? bodySha256(new Uint8Array(await c.req.arrayBuffer())),
  );
  if (!signedBy(key, message, signature))
    throw unauthorized(`The request is not signed by that ${signer.via}.`);
  const device = await standingDevices(db)
    .select("devices.user_id")
    .where("devices.key", "=", key)
    .where("devices.role", "=", signer.role)
    .executeTakeFirst();
  if (!device) {
    const frozen = await db
      .selectFrom("devices")
      .innerJoin("users", "users.id", "devices.user_id")
      .select("users.frozen_at")
      .where("devices.key", "=", key)
      .where("devices.role", "=", signer.role)
      .where("users.deleted_at", "is", null)
      .where("users.frozen_at", "is not", null)
      .executeTakeFirst();
    if (frozen) throw accountFrozen();
    throw unauthorized(`This ${signer.via} is not on an account.`);
  }
  const extension = (c as Context<Env>).get("extension");
  if (extension?.isDeviceStanding) {
    const standing = await extension.isDeviceStanding(db, {
      userId: device.user_id,
      key,
      role: signer.role,
    });
    if (!standing.standing) {
      if (standing.reason === "pending_approval") {
        throw new ApiFailure(
          403,
          "device_pending_approval",
          standing.message ?? "This device is awaiting admin approval.",
        );
      }
      throw forbidden(
        standing.message ??
          "This device is not permitted to access this server.",
      );
    }
  }
  const expiresAt = signedAt + HOST_CLOCK_SECONDS * 1000;
  const store = replayStore ?? replayStoreFor(db);
  await store.take(signature, expiresAt);
  return {
    identity: {
      userId: device.user_id,
      via: signer.via,
      deviceKey: key,
      expiresAt: new Date(expiresAt),
    },
    checkBody: (sha256) => {
      if (declared !== undefined && sha256 !== declared)
        throw badRequest("The body does not match its X-Body-Sha256.");
    },
  };
}

/** Refuses a sign-in that is none of the ways in `accept`. */
function admit(
  identity: Identity,
  accept: readonly SignIn[],
  appOrigin?: string,
) {
  if (identity.via === "mac") throw unauthorized("Update Sikemux to sign in.");
  if (!accept.includes(identity.via))
    throw forbidden(
      `Only the phone app and ${appHostOf(appOrigin)} may do this.`,
    );
}

/**
 * Puts who signed in on the context: from `Authorization: Bearer <token>`, or from a request a
 * host signed. Only the ways in `accept` lists get through; by default, the phone's and the web
 * app's sign-ins.
 */
export function requireIdentity(
  verifier: Verifier,
  db: Kysely<Tables>,
  {
    allowDeleted = false,
    accept = ["session"],
    streamed = () => false,
    replayStore,
  }: {
    allowDeleted?: boolean;
    accept?: readonly SignIn[];
    /** Whether a request's body is left for its handler to hash as it streams it. */
    streamed?: (c: Context) => boolean;
    /** Optional replay store override; defaults to the app's or database's Postgres-backed store. */
    replayStore?: SignatureReplayStore;
  } = {},
): MiddlewareHandler<AuthEnv> {
  return async (c, next) => {
    const header = c.req.header("authorization") ?? "";
    const signed = SIGNED_SCHEME.exec(header);
    const bearer = /^Bearer\s+(\S+)$/i.exec(header);
    let identity: Identity;
    let checkBody: (bodySha256: string) => void = () => undefined;
    const scheme = signed?.[1] as keyof typeof SIGNERS | undefined;
    if (signed && scheme && accept.includes(SIGNERS[scheme].via)) {
      ({ identity, checkBody } = await signedIdentity(
        c,
        db,
        signed.slice(1) as [keyof typeof SIGNERS, string, string, string],
        streamed(c),
        replayStore ?? c.get("replayStore"),
      ));
    } else if (bearer?.[1]) {
      identity = await verifier.verify(bearer[1]);
      await checkStanding(db, identity, {
        allowDeleted,
        appOrigin: c.get("appOrigin"),
      });
    } else {
      throw unauthorized(
        accept.includes("device")
          ? "Sign in first: send Authorization: Bearer <token>, or sign the request with the device's key."
          : accept.includes("host")
            ? "Sign in first: send Authorization: Bearer <token>, or sign the request as a host."
            : "Sign in first: send Authorization: Bearer <token>.",
      );
    }
    admit(identity, accept, c.get("appOrigin"));
    c.set("identity", identity);
    c.set("checkBody", checkBody);
    c.set(
      "log",
      c.get("log").child({ userId: identity.userId, via: identity.via }),
    );
    reportAs(identity.userId);
    await next();
  };
}

/** After requireIdentity: narrows a route to some of the ways in its router takes. */
export function allow(...accept: SignIn[]): MiddlewareHandler<AuthEnv> {
  return async (c, next) => {
    const identity = c.get("identity");
    admit(identity, accept, c.get("appOrigin"));
    await next();
  };
}

/** How recently the person must have proved their first factor for what cannot be taken back. */
const REVERIFY_MINUTES = 10;

/** After requireIdentity: asks the phone or the web app to verify the person again first, unless they did lately. */
export function requireRecentSignIn(): MiddlewareHandler<AuthEnv> {
  return async (c, next) => {
    const { factorAgeMinutes } = c.get("identity");
    if (factorAgeMinutes === undefined || factorAgeMinutes > REVERIFY_MINUTES)
      throw new ApiFailure(403, "reverify_required", "reverify", {
        reverifyWithinMinutes: REVERIFY_MINUTES,
      });
    await next();
  };
}

/**
 * Authenticates an optional `Authorization` header (Clerk session or Mac OAuth Bearer token, or a
 * signed `SikemuxHost` / `SikemuxDevice` request). Returns null when no `Authorization` header is
 * sent, and throws 401 when one is present but invalid.
 */
export async function optionalIdentity<E extends Env = Env>(
  c: Context<E>,
  verifier: Verifier,
  db: Kysely<Tables>,
  replayStore?: SignatureReplayStore,
): Promise<Identity | null> {
  const header = c.req.header("authorization")?.trim() ?? "";
  if (!header) return null;

  const signed = SIGNED_SCHEME.exec(header);
  const bearer = /^Bearer\s+(\S+)$/i.exec(header);
  let identity: Identity;
  const scheme = signed?.[1] as keyof typeof SIGNERS | undefined;
  if (signed && scheme) {
    ({ identity } = await signedIdentity(
      c,
      db,
      signed.slice(1) as [keyof typeof SIGNERS, string, string, string],
      false,
      replayStore ?? c.get("replayStore"),
    ));
  } else if (bearer?.[1]) {
    identity = await verifier.verify(bearer[1]);
    await checkStanding(db, identity, {
      allowDeleted: false,
      appOrigin: c.get("appOrigin"),
    });
  } else {
    throw unauthorized(
      "Authorization must be Bearer <token>, SikemuxHost, or SikemuxDevice.",
    );
  }
  const envCtx = c as unknown as Context<Env>;
  envCtx.set(
    "log",
    envCtx.get("log").child({ userId: identity.userId, via: identity.via }),
  );
  reportAs(identity.userId);
  return identity;
}

/** Whether the sign-in is the phone's or the web app's. */
export function isSession(identity: Identity): boolean {
  return identity.via === "session";
}

/** Whether the sign-in is the web app's: the verifier lets a session token name only its origin. */
export function isWeb(identity: Identity): boolean {
  return isSession(identity) && identity.origin !== undefined;
}
