import type { Services } from "../app.ts";
import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import type { Hook, HookAccepted, HookHeader } from "@sikemux/protocol";
import { hookMethodValues } from "@sikemux/protocol";
import {
  defaultHookSealPubkeyId,
  parseHookSealPubkey,
  sealHookPayload,
} from "@sikemux/protocol/hook-seal";
import { Hono, type Context, type MiddlewareHandler } from "hono";
import { bodyLimit } from "hono/body-limit";
import { sql, type Kysely, type Transaction } from "kysely";

import { requireIdentity, type AuthEnv } from "../auth.ts";
import { SCOPE_ID_RE } from "../cloud-state/store.ts";
import type { Tables } from "../db.ts";
import {
  ApiFailure,
  badRequest,
  errorResponse,
  notFound,
  oneOf,
  readBody,
  type Env,
} from "../http.ts";
import { HOOK_OPTIONS } from "./options.ts";

const HOOK_ID = /^[0-9a-f]{32}$/;
const TOKEN = /^[0-9a-f]{64}$/;
const MAX_QUERY = 8192;
const MAX_HEADERS = 200;

/** Headers the connection or the proxy in front of the API added, which say nothing of the sender's request. */
const DROPPED_HEADERS = new Set([
  "connection",
  "content-length",
  "forwarded",
  "host",
  "keep-alive",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
  "via",
  "x-real-ip",
]);

function kept(name: string): boolean {
  return (
    !DROPPED_HEADERS.has(name) &&
    !name.startsWith("x-forwarded-") &&
    !name.startsWith("proxy-")
  );
}

function sha256(text: string): Buffer {
  return createHash("sha256").update(text).digest();
}

function hostKey(c: Context<AuthEnv>): string {
  const key = c.get("identity").deviceKey;
  if (!key) throw new ApiFailure(403, "forbidden", "Only a host has webhooks.");
  return key;
}

/**
 * Checks whether `userId` may register, subscribe to, or delete webhooks for `scopeId`.
 * Personal scopes match `personal:<userId>` directly; shared scopes require active `scope_members`.
 */
export async function isAuthorizedScope(
  db: Kysely<Tables> | Transaction<Tables>,
  scopeId: string,
  userId: string,
): Promise<boolean> {
  if (!SCOPE_ID_RE.test(scopeId)) return false;
  if (scopeId.startsWith("personal:")) return scopeId === `personal:${userId}`;
  const member = await db
    .selectFrom("scope_members")
    .select("user_id")
    .where("scope_id", "=", scopeId)
    .where("user_id", "=", userId)
    .where("revoked_at", "is", null)
    .executeTakeFirst();
  return member !== undefined;
}

function normalizeCapabilities(caps: readonly string[] | undefined): string[] {
  if (!caps || caps.length === 0) return [];
  return [...new Set(caps)];
}

/** Hosts adding and removing the webhook addresses that reach them wherever they are. */
export function hookRoutes({
  database: { db },
  verifier,
  hookHosts: hosts,
  apiOrigin,
  featureHooks = true,
}: Pick<
  Services,
  "database" | "verifier" | "hookHosts" | "apiOrigin" | "featureHooks"
>) {
  const hooksEnabled: MiddlewareHandler<AuthEnv> = async (_c, next) => {
    if (!featureHooks)
      throw new ApiFailure(
        503,
        "unavailable",
        "Webhooks are disabled on this server.",
      );
    await next();
  };
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const app = new Hono<AuthEnv>();

  app.post("/", hooksEnabled, asHost, async (c) => {
    const key = hostKey(c);
    const userId = c.get("identity").userId;
    const {
      token,
      scopeId,
      triggerId,
      sealPubkeyId,
      sealPubkey,
      requiredCapabilities,
      ttlSeconds,
    } = await readBody(c, "HookAdd");

    if (scopeId !== undefined) {
      const allowed = await isAuthorizedScope(db, scopeId, userId);
      if (!allowed)
        throw new ApiFailure(
          403,
          "forbidden",
          "You are not an active member of this webhook scope.",
        );
    }

    let resolvedSealPubkeyId: string | null = sealPubkeyId ?? null;
    if (sealPubkey !== undefined) {
      try {
        parseHookSealPubkey(sealPubkey);
      } catch (error) {
        throw badRequest(
          error instanceof Error ? error.message : "Invalid sealPubkey.",
        );
      }
      resolvedSealPubkeyId =
        sealPubkeyId ?? defaultHookSealPubkeyId(sealPubkey);
    }

    const normalizedCaps = normalizeCapabilities(requiredCapabilities);
    const resolvedTtlSeconds =
      ttlSeconds ??
      Math.floor(
        (scopeId !== undefined
          ? HOOK_OPTIONS.scopeKeptMs
          : HOOK_OPTIONS.keptMs) / 1000,
      );

    const hook = await db.transaction().execute(async (trx) => {
      if (scopeId !== undefined) {
        await sql`select pg_advisory_xact_lock(hashtext(${`hooks:${scopeId}`}))`.execute(
          trx,
        );
        const held = await trx
          .selectFrom("hooks")
          .select((eb) => eb.fn.countAll<string>().as("count"))
          .where("scope_id", "=", scopeId)
          .executeTakeFirstOrThrow();
        if (Number(held.count) >= HOOK_OPTIONS.hooksPerScope)
          throw new ApiFailure(
            409,
            "conflict",
            `A scope may have ${HOOK_OPTIONS.hooksPerScope} webhooks.`,
          );
      } else {
        await trx
          .selectFrom("devices")
          .select("key")
          .where("key", "=", key)
          .forUpdate()
          .execute();
        const held = await trx
          .selectFrom("hooks")
          .select((eb) => eb.fn.countAll<string>().as("count"))
          .where("host_key", "=", key)
          .where("scope_id", "is", null)
          .executeTakeFirstOrThrow();
        if (Number(held.count) >= HOOK_OPTIONS.hooksPerHost)
          throw new ApiFailure(
            409,
            "conflict",
            `A host may have ${HOOK_OPTIONS.hooksPerHost} webhooks.`,
          );
      }
      return trx
        .insertInto("hooks")
        .values({
          id: randomBytes(16).toString("hex"),
          user_id: userId,
          host_key: key,
          token_sha256: sha256(token),
          scope_id: scopeId ?? null,
          trigger_id: triggerId ?? null,
          seal_pubkey_id: resolvedSealPubkeyId,
          seal_pubkey: sealPubkey ?? null,
          required_capabilities: normalizedCaps,
          ttl_seconds: resolvedTtlSeconds,
        })
        .returning([
          "id",
          "created_at",
          "scope_id",
          "trigger_id",
          "seal_pubkey_id",
        ])
        .executeTakeFirstOrThrow();
    });
    const body: Hook = {
      id: hook.id,
      url: `${apiOrigin}/v1/hooks/${hook.id}/${token}`,
      createdAt: hook.created_at.toISOString(),
      ...(hook.scope_id ? { scopeId: hook.scope_id } : {}),
      ...(hook.trigger_id ? { triggerId: hook.trigger_id } : {}),
      ...(hook.seal_pubkey_id ? { sealPubkeyId: hook.seal_pubkey_id } : {}),
    };
    return c.json(body, 201);
  });

  app.delete("/:hookId", hooksEnabled, asHost, async (c) => {
    const key = hostKey(c);
    const userId = c.get("identity").userId;
    const hookId = c.req.param("hookId");
    const existing = await db
      .selectFrom("hooks")
      .select(["id", "host_key", "scope_id", "user_id"])
      .where("id", "=", hookId)
      .executeTakeFirst();
    if (existing) {
      const canDelete =
        existing.host_key === key ||
        (existing.scope_id !== null &&
          (await isAuthorizedScope(db, existing.scope_id, userId))) ||
        (existing.host_key === null && existing.user_id === userId);
      if (canDelete) {
        await db.deleteFrom("hooks").where("id", "=", hookId).execute();
      }
    }
    hosts.checkIdle(key);
    return c.body(null, 204);
  });

  return app;
}

/**
 * What senders post to a webhook. Scope-bound webhooks seal payloads at ingress under the scope's
 * public key (zero plaintext persisted) and queue deliveries for atomic lease claim across any
 * online capable host in the scope; legacy host-bound hooks retain direct per-host delivery.
 */
export function hookReceiveRoutes({
  database: { db },
  limiter,
  hookHosts: hosts,
  featureHooks = true,
}: Pick<Services, "database" | "limiter" | "hookHosts" | "featureHooks">) {
  const receive = new Hono<Env>();
  receive.on(
    hookMethodValues.map((method) => method.toUpperCase()),
    "/:hookId/:token",
    async (_c, next) => {
      if (!featureHooks)
        throw new ApiFailure(
          503,
          "unavailable",
          "Webhooks are disabled on this server.",
        );
      await next();
    },
    bodyLimit({
      maxSize: HOOK_OPTIONS.maxBodyBytes,
      onError: (c) =>
        errorResponse(
          c,
          413,
          "payload_too_large",
          `A webhook takes bodies of at most ${HOOK_OPTIONS.maxBodyBytes} bytes.`,
        ),
    }),
    async (c) => {
      const id = c.req.param("hookId");
      const token = c.req.param("token");
      const unknown = () => notFound("No webhook has this address.");
      if (!HOOK_ID.test(id) || !TOKEN.test(token)) throw unknown();
      if (!limiter.allow(`hook:${id}`, HOOK_OPTIONS.requestsPerMinute)) {
        c.header("retry-after", "60");
        throw new ApiFailure(
          429,
          "rate_limited",
          `This webhook takes at most ${HOOK_OPTIONS.requestsPerMinute} requests a minute.`,
        );
      }
      const hook = await db
        .selectFrom("hooks")
        .select([
          "host_key",
          "token_sha256",
          "scope_id",
          "seal_pubkey_id",
          "seal_pubkey",
          "required_capabilities",
          "ttl_seconds",
        ])
        .where("id", "=", id)
        .executeTakeFirst();
      if (!hook || !timingSafeEqual(hook.token_sha256, sha256(token)))
        throw unknown();

      const query = new URL(c.req.url).search.slice(1);
      if (query.length > MAX_QUERY)
        throw badRequest(
          `A webhook takes a query of at most ${MAX_QUERY} characters.`,
        );
      const headers: HookHeader[] = [];
      c.req.raw.headers.forEach((value, name) => {
        if (kept(name)) headers.push({ name, value });
      });
      if (headers.length > MAX_HEADERS)
        throw badRequest(`A webhook takes at most ${MAX_HEADERS} headers.`);
      const method = oneOf(
        "method",
        c.req.method.toLowerCase(),
        hookMethodValues,
      );
      const rawBody = Buffer.from(await c.req.arrayBuffer());

      let storedMethod = method;
      let storedHeaders = JSON.stringify(headers);
      let storedQuery = query;
      let storedBody = rawBody;
      let sealedPayload: string | null = null;
      let payloadBytes = rawBody.length;

      if (hook.seal_pubkey) {
        const plaintext = Buffer.from(
          JSON.stringify({
            method,
            headers,
            query,
            body: rawBody.toString("base64"),
          }),
          "utf8",
        );
        try {
          sealedPayload = sealHookPayload(plaintext, hook.seal_pubkey, {
            hookId: id,
            scopeId: hook.scope_id ?? "legacy",
            sealPubkeyId: hook.seal_pubkey_id ?? "v1",
          });
        } finally {
          plaintext.fill(0);
          rawBody.fill(0);
        }
        storedMethod = "post";
        storedHeaders = "[]";
        storedQuery = "";
        storedBody = Buffer.alloc(0);
        payloadBytes = sealedPayload.length;
      }

      const requiredCaps = hook.required_capabilities ?? [];
      const delivery = await db.transaction().execute(async (trx) => {
        if (hook.scope_id) {
          await sql`select pg_advisory_xact_lock(hashtext(${`hook_queue:${hook.scope_id}`}))`.execute(
            trx,
          );
          const waiting = await trx
            .selectFrom("hook_deliveries")
            .select((eb) => [
              eb.fn.countAll<string>().as("count"),
              sql<string>`coalesce(sum(length(body) + coalesce(length(sealed_payload), 0)), 0)`.as(
                "bytes",
              ),
            ])
            .where("scope_id", "=", hook.scope_id)
            .where("status", "in", ["queued", "leased", "waiting_capability"])
            .executeTakeFirstOrThrow();
          if (
            Number(waiting.count) >= HOOK_OPTIONS.waitingPerScope ||
            Number(waiting.bytes) + payloadBytes >
              HOOK_OPTIONS.waitingBytesPerScope
          )
            throw new ApiFailure(
              429,
              "rate_limited",
              "The webhook's scope has as many requests waiting as it may hold.",
            );
          const initialStatus = hosts.hasCapableHost(
            hook.scope_id,
            requiredCaps,
          )
            ? ("queued" as const)
            : ("waiting_capability" as const);
          return trx
            .insertInto("hook_deliveries")
            .values({
              hook_id: id,
              host_key: hook.host_key,
              scope_id: hook.scope_id,
              status: initialStatus,
              required_capabilities: requiredCaps,
              sealed_payload: sealedPayload,
              expires_at: sql<Date>`now() + make_interval(secs => ${hook.ttl_seconds})`,
              method: storedMethod,
              headers: storedHeaders,
              query: storedQuery,
              body: storedBody,
            })
            .returning("id")
            .executeTakeFirstOrThrow();
        }

        if (hook.host_key) {
          await trx
            .selectFrom("devices")
            .select("key")
            .where("key", "=", hook.host_key)
            .forUpdate()
            .execute();
        }
        const waiting = await trx
          .selectFrom("hook_deliveries")
          .select((eb) => [
            eb.fn.countAll<string>().as("count"),
            sql<string>`coalesce(sum(length(body) + coalesce(length(sealed_payload), 0)), 0)`.as(
              "bytes",
            ),
          ])
          .$if(hook.host_key !== null, (q) =>
            q.where("host_key", "=", hook.host_key),
          )
          .$if(hook.host_key === null, (q) => q.where("hook_id", "=", id))
          .executeTakeFirstOrThrow();
        if (
          Number(waiting.count) >= HOOK_OPTIONS.waitingPerHost ||
          Number(waiting.bytes) + payloadBytes >
            HOOK_OPTIONS.waitingBytesPerHost
        )
          throw new ApiFailure(
            429,
            "rate_limited",
            "The webhook's host has as many requests waiting as it may hold.",
          );
        return trx
          .insertInto("hook_deliveries")
          .values({
            hook_id: id,
            host_key: hook.host_key,
            scope_id: null,
            status: "queued",
            required_capabilities: [],
            sealed_payload: sealedPayload,
            expires_at: sql<Date>`now() + make_interval(secs => ${hook.ttl_seconds})`,
            method: storedMethod,
            headers: storedHeaders,
            query: storedQuery,
            body: storedBody,
          })
          .returning("id")
          .executeTakeFirstOrThrow();
      });

      if (hook.scope_id) {
        hosts.wakeScope(hook.scope_id, hook.host_key, requiredCaps);
      } else if (hook.host_key) {
        hosts.wake(hook.host_key);
      }
      const accepted: HookAccepted = { id: delivery.id };
      return c.json(accepted, 202);
    },
  );
  return receive;
}
