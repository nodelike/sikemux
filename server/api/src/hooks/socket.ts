import type {
  HookClientMessage,
  HookDelivery,
  HookHello,
  HookServerMessage,
  TriggerDelivery,
} from "@sikemux/protocol";
import { HookCloseCode } from "@sikemux/protocol";
import { sql } from "kysely";
import type { WebSocket } from "ws";

import { hooksMessage } from "../devices/signature.ts";
import { hostAccounts } from "../devices/standing.ts";
import {
  ChallengedSocket,
  type SocketContext,
  type SocketKind,
} from "../sockets/socket.ts";
import type { HookHost, HookHosts } from "./hosts.ts";
import type { HookOptions } from "./options.ts";
import { isAuthorizedScope } from "./routes.ts";

interface HookContext extends SocketContext {
  hosts: HookHosts;
  options: HookOptions;
  trackCleanup?: (work: Promise<unknown>) => void;
}

export const HOOK_SOCKET: SocketKind = {
  name: "hooks",
  incoming: "HookClientMessage",
  codes: HookCloseCode,
};

interface Host {
  userId: string;
  key: string;
  scopeIds: ReadonlySet<string>;
  capabilities: ReadonlySet<string>;
  priority: number;
}

interface InFlight {
  scopeId: string | null;
  fencingEpoch: number | undefined;
}

/** Closes the connections of hosts no longer on their account, `userId`'s or everyone's. */
export async function recheckHookHosts(
  context: Pick<HookContext, "db" | "hosts">,
  userId?: string,
) {
  const hosts = context.hosts.of(userId);
  const standing = await hostAccounts(
    context.db,
    hosts.map((host) => host.key),
  );
  for (const host of hosts)
    if (standing.get(host.key) !== host.userId) host.removed();
}

/**
 * One host's connection for its webhooks: legacy host-bound requests and scope-bound leased
 * deliveries, sent oldest first a few ahead of the host's answers, and kept until it says it
 * handled each.
 */
export class HookSocket extends ChallengedSocket<
  HookClientMessage,
  HookHello,
  Host
> {
  private readonly ahead = new Map<string, InFlight>();
  private readonly aheadTriggers = new Map<
    string,
    { scopeId: string; fencingEpoch: number }
  >();
  private retryTimer: NodeJS.Timeout | undefined;
  private readonly leaseTimers = new Map<string, NodeJS.Timeout>();
  private readonly triggerLeaseTimers = new Map<string, NodeJS.Timeout>();
  private member: HookHost | undefined;

  private readonly context: HookContext;

  constructor(ws: WebSocket, ip: string, context: HookContext) {
    super(ws, ip, context, HOOK_SOCKET);
    this.context = context;
  }

  bye(reconnectAfterMs: number) {
    if (this.phase === "closing") return;
    this.send({ type: "bye", reconnectAfterMs });
    this.close(HookCloseCode.restarting, "restarting");
  }

  protected limits() {
    const { messagesPerSecond, maxMessageBytes } = this.context.options;
    return { perSecond: messagesPerSecond, bytes: maxMessageBytes };
  }

  private send(message: HookServerMessage) {
    this.write(message);
  }

  protected async prove(hello: HookHello): Promise<Host | undefined> {
    const userId = await this.provenHost(
      hello.key,
      hooksMessage(this.nonce, hello.key),
      hello.signature,
    );
    const authorizedScopes = new Set<string>();
    if (hello.scopeIds) {
      for (const scopeId of new Set(hello.scopeIds)) {
        if (await isAuthorizedScope(this.context.db, scopeId, userId)) {
          authorizedScopes.add(scopeId);
        }
      }
    }
    const host: Host = {
      userId,
      key: hello.key,
      scopeIds: authorizedScopes,
      capabilities: new Set(hello.capabilities ?? []),
      priority: hello.priority ?? 0,
    };
    this.member = {
      ...host,
      wake: () => this.wake(host),
      notify: (message) => {
        if (this.phase === "open") this.send(message);
      },
      checkIdle: () =>
        this.serially(async () => {
          await this.closeIfIdle(host);
        }),
      replaced: () =>
        this.close(HookCloseCode.replaced, "a newer connection for this host"),
      removed: () =>
        this.close(HookCloseCode.unauthenticated, "no longer on an account"),
      bye: (reconnectAfterMs) => this.bye(reconnectAfterMs),
    };
    this.context.hosts.admit(this.member);
    return host;
  }

  protected async opened(host: Host) {
    this.send({ type: "ready", heartbeatMs: this.context.options.heartbeatMs });
    if (await this.closeIfIdle(host)) return;
    await this.deliver(host);
  }

  protected handle(message: Exclude<HookClientMessage, HookHello>, host: Host) {
    if (message.type === "trigger_done") {
      const inflight = this.aheadTriggers.get(message.id);
      if (!inflight) return;
      this.aheadTriggers.delete(message.id);
      const leaseTimer = this.triggerLeaseTimers.get(message.id);
      if (leaseTimer) {
        clearTimeout(leaseTimer);
        this.triggerLeaseTimers.delete(message.id);
      }
      this.serially(async () => {
        await this.finishTriggerDelivery(
          host,
          message.id,
          inflight.scopeId,
          message.handled,
          message.fencingEpoch,
        );
        await this.deliver(host);
      });
      return;
    }
    if (message.type !== "done") return;
    const inflight = this.ahead.get(message.id);
    if (!inflight) return;
    this.ahead.delete(message.id);
    const leaseTimer = this.leaseTimers.get(message.id);
    if (leaseTimer) {
      clearTimeout(leaseTimer);
      this.leaseTimers.delete(message.id);
    }
    this.serially(async () => {
      if (inflight.scopeId !== null) {
        await this.finishScopeDelivery(
          host,
          message.id,
          inflight.scopeId,
          message.handled,
          message.fencingEpoch,
        );
      } else if (message.handled) {
        await this.forgetLegacy(host, message.id);
      } else {
        await this.laterLegacy(host, message.id);
      }
      await this.deliver(host);
    });
  }

  private wake(host: Host) {
    this.wakeOnce(() => this.deliver(host));
  }

  /** Closes as idle when the host has no legacy/scope webhooks, triggers, or pending deliveries. */
  private async closeIfIdle(host: Host): Promise<boolean> {
    const { db } = this.context;
    const scopeList = [...host.scopeIds];
    const [
      legacyHook,
      legacyWaiting,
      scopeHook,
      scopeWaiting,
      scopeTrigger,
      triggerWaiting,
    ] = await Promise.all([
      db
        .selectFrom("hooks")
        .select("id")
        .where("host_key", "=", host.key)
        .where("scope_id", "is", null)
        .limit(1)
        .executeTakeFirst(),
      db
        .selectFrom("hook_deliveries")
        .select("id")
        .where("host_key", "=", host.key)
        .where("scope_id", "is", null)
        .limit(1)
        .executeTakeFirst(),
      scopeList.length > 0
        ? db
            .selectFrom("hooks")
            .select("id")
            .where("scope_id", "in", scopeList)
            .limit(1)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("hook_deliveries")
            .select("id")
            .where("scope_id", "in", scopeList)
            .where("status", "in", ["queued", "leased", "waiting_capability"])
            .limit(1)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("scope_triggers")
            .select("trigger_id")
            .where("scope_id", "in", scopeList)
            .where("deleted_at", "is", null)
            .where("enabled", "=", true)
            .limit(1)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("trigger_deliveries")
            .select("id")
            .where("scope_id", "in", scopeList)
            .where("status", "in", ["queued", "leased", "waiting_capability"])
            .limit(1)
            .executeTakeFirst()
        : Promise.resolve(undefined),
    ]);
    if (
      legacyHook ||
      legacyWaiting ||
      scopeHook ||
      scopeWaiting ||
      scopeTrigger ||
      triggerWaiting
    )
      return false;
    this.close(HookCloseCode.idle, "no webhooks");
    return true;
  }

  private async deliver(host: Host) {
    const { options } = this.context;
    const room =
      options.deliveriesAhead - (this.ahead.size + this.aheadTriggers.size);
    if (this.phase !== "open" || room <= 0) return;
    if (this.ws.bufferedAmount > options.dropBytes) {
      this.close(HookCloseCode.overloaded, "not reading");
      return;
    }

    let sent = 0;
    if (host.scopeIds.size > 0) {
      sent += await this.deliverScoped(host, room);
    }
    const triggerRoom =
      options.deliveriesAhead - (this.ahead.size + this.aheadTriggers.size);
    if (this.phase === "open" && host.scopeIds.size > 0 && triggerRoom > 0) {
      sent += await this.deliverTriggers(host, triggerRoom);
    }
    const remaining =
      options.deliveriesAhead - (this.ahead.size + this.aheadTriggers.size);
    if (this.phase === "open" && remaining > 0) {
      sent += await this.deliverLegacy(host, remaining);
    }
    if (this.phase === "open" && sent < room) {
      await this.wakeForRetries(host);
    }
  }

  private async deliverScoped(host: Host, room: number): Promise<number> {
    const { db, hosts, options } = this.context;
    const scopeList = [...host.scopeIds];
    const capList = [...host.capabilities];
    const inFlightIds = [...this.ahead.keys()];
    const leaseSecs = options.leaseMs / 1000;

    const { claimed, deferredHomeHosts } = await db
      .transaction()
      .execute(async (trx) => {
        const candidates = await trx
          .selectFrom("hook_deliveries as d")
          .innerJoin("hooks as h", "h.id", "d.hook_id")
          .select([
            "d.id",
            "d.hook_id",
            "d.received_at",
            "d.method",
            "d.headers",
            "d.query",
            "d.body",
            "d.scope_id",
            "d.status",
            "d.fencing_epoch",
            "d.required_capabilities",
            "d.sealed_payload",
            "h.host_key as home_host_key",
            "h.trigger_id",
            "h.seal_pubkey_id",
          ])
          .where("d.scope_id", "in", scopeList)
          .where("d.expires_at", ">", sql<Date>`now()`)
          .where((eb) =>
            eb.or([
              eb.and([
                eb("d.status", "in", ["queued", "waiting_capability"]),
                eb.or([
                  eb("d.retry_at", "is", null),
                  eb("d.retry_at", "<=", sql<Date>`now()`),
                ]),
              ]),
              eb.and([
                eb("d.status", "=", "leased"),
                eb("d.lease_until", "<=", sql<Date>`now()`),
              ]),
            ]),
          )
          .where(sql<boolean>`d.required_capabilities <@ ${capList}::text[]`)
          .$if(inFlightIds.length > 0, (q) =>
            q.where("d.id", "not in", inFlightIds),
          )
          .orderBy("d.id")
          .limit(room * 4)
          .modifyEnd(sql`for update of d skip locked`)
          .execute();

        const toClaim: typeof candidates = [];
        const deferred = new Set<string>();
        for (const candidate of candidates) {
          if (toClaim.length >= room) break;
          const scopeId = candidate.scope_id;
          if (!scopeId) continue;
          const preferHome =
            candidate.fencing_epoch === 0 &&
            candidate.status !== "leased" &&
            candidate.home_host_key !== null &&
            candidate.home_host_key !== host.key &&
            hosts.isCapableOnline(
              candidate.home_host_key,
              scopeId,
              candidate.required_capabilities,
            );
          if (preferHome && candidate.home_host_key) {
            deferred.add(candidate.home_host_key);
            continue;
          }
          toClaim.push(candidate);
        }

        if (toClaim.length === 0) {
          return { claimed: [], deferredHomeHosts: [...deferred] };
        }

        const updated = await trx
          .updateTable("hook_deliveries")
          .set((eb) => ({
            status: "leased",
            lease_holder_host_key: host.key,
            lease_until: sql<Date>`now() + make_interval(secs => ${leaseSecs})`,
            fencing_epoch: eb("fencing_epoch", "+", 1),
          }))
          .where(
            "id",
            "in",
            toClaim.map((row) => row.id),
          )
          .returning(["id", "fencing_epoch"])
          .execute();

        const epochById = new Map(
          updated.map((row) => [row.id, row.fencing_epoch] as const),
        );
        return {
          claimed: toClaim.map((row) => ({
            row,
            fencingEpoch: epochById.get(row.id) ?? row.fencing_epoch + 1,
          })),
          deferredHomeHosts: [...deferred],
        };
      });

    for (const homeKey of deferredHomeHosts) {
      hosts.wake(homeKey);
    }

    if (this.phase !== "open") {
      if (claimed.length > 0) {
        await this.releaseClaimedIds(
          host.key,
          claimed.map(({ row }) => row.id),
        );
      }
      return 0;
    }

    for (const { row, fencingEpoch } of claimed) {
      if (this.phase !== "open") break;
      const delivery: HookDelivery = {
        id: row.id,
        hook: row.hook_id,
        receivedAt: row.received_at.toISOString(),
        method: row.method,
        headers: row.headers,
        query: row.query,
        body: row.body.toString("base64"),
        ...(row.scope_id ? { scopeId: row.scope_id } : {}),
        ...(row.trigger_id ? { triggerId: row.trigger_id } : {}),
        fencingEpoch,
        ...(row.seal_pubkey_id ? { sealPubkeyId: row.seal_pubkey_id } : {}),
        ...(row.sealed_payload ? { sealedPayload: row.sealed_payload } : {}),
        ...(row.required_capabilities.length > 0
          ? { requiredCapabilities: row.required_capabilities }
          : {}),
      };
      this.ahead.set(row.id, {
        scopeId: row.scope_id,
        fencingEpoch,
      });
      if (row.scope_id) {
        const scopeId = row.scope_id;
        const requiredCaps = row.required_capabilities;
        const prevTimer = this.leaseTimers.get(row.id);
        if (prevTimer) clearTimeout(prevTimer);
        const timer = setTimeout(() => {
          this.leaseTimers.delete(row.id);
          if (this.ahead.has(row.id)) {
            hosts.wakeScope(scopeId, null, requiredCaps, host.key);
          }
        }, options.leaseMs + 25);
        this.leaseTimers.set(row.id, timer);
      }
      this.send({ type: "delivery", delivery });
    }
    return claimed.length;
  }

  private async deliverTriggers(host: Host, room: number): Promise<number> {
    const { db, hosts, options } = this.context;
    const scopeList = [...host.scopeIds];
    const capList = [...host.capabilities];
    const inFlightIds = [...this.aheadTriggers.keys()];
    const leaseSecs = options.leaseMs / 1000;

    const { claimed, deferredPreferredHosts } = await db
      .transaction()
      .execute(async (trx) => {
        const candidates = await trx
          .selectFrom("trigger_deliveries as d")
          .innerJoin("scope_triggers as t", "t.trigger_id", "d.trigger_id")
          .select([
            "d.id",
            "d.trigger_id",
            "d.scope_id",
            "d.idempotency_key",
            "d.due_at",
            "d.status",
            "d.fencing_epoch",
            "d.required_capabilities",
            "d.preferred_host_key",
            "d.attempts",
            "t.kind",
            "t.target_kind",
            "t.epoch",
            "t.sealed_spec",
          ])
          .where("d.scope_id", "in", scopeList)
          .where("t.deleted_at", "is", null)
          .where("d.expires_at", ">", sql<Date>`now()`)
          .where((eb) =>
            eb.or([
              eb.and([
                eb("d.status", "in", ["queued", "waiting_capability"]),
                eb("d.retry_at", "<=", sql<Date>`now()`),
              ]),
              eb.and([
                eb("d.status", "=", "leased"),
                eb("d.lease_until", "<=", sql<Date>`now()`),
              ]),
            ]),
          )
          .where(sql<boolean>`d.required_capabilities <@ ${capList}::text[]`)
          .$if(inFlightIds.length > 0, (q) =>
            q.where("d.id", "not in", inFlightIds),
          )
          .orderBy("d.due_at", "asc")
          .orderBy("d.id", "asc")
          .limit(room * 4)
          .modifyEnd(sql`for update of d skip locked`)
          .execute();

        const toClaim: typeof candidates = [];
        const deferred = new Set<string>();
        for (const candidate of candidates) {
          if (toClaim.length >= room) break;
          const preferHome =
            candidate.fencing_epoch === 0 &&
            candidate.status !== "leased" &&
            candidate.preferred_host_key !== null &&
            candidate.preferred_host_key !== host.key &&
            hosts.isCapableOnline(
              candidate.preferred_host_key,
              candidate.scope_id,
              candidate.required_capabilities,
            );
          if (preferHome && candidate.preferred_host_key) {
            deferred.add(candidate.preferred_host_key);
            continue;
          }
          toClaim.push(candidate);
        }

        if (toClaim.length === 0) {
          return { claimed: [], deferredPreferredHosts: [...deferred] };
        }

        const updated = await trx
          .updateTable("trigger_deliveries")
          .set((eb) => ({
            status: "leased",
            lease_holder_host_key: host.key,
            lease_until: sql<Date>`now() + make_interval(secs => ${leaseSecs})`,
            fencing_epoch: eb("fencing_epoch", "+", 1),
            attempts: eb("attempts", "+", 1),
          }))
          .where(
            "id",
            "in",
            toClaim.map((row) => row.id),
          )
          .returning(["id", "fencing_epoch", "attempts"])
          .execute();

        const metaById = new Map(
          updated.map(
            (row) =>
              [
                row.id,
                { fencingEpoch: row.fencing_epoch, attempt: row.attempts },
              ] as const,
          ),
        );
        return {
          claimed: toClaim.map((row) => {
            const meta = metaById.get(row.id);
            return {
              row,
              fencingEpoch: meta?.fencingEpoch ?? row.fencing_epoch + 1,
              attempt: meta?.attempt ?? row.attempts + 1,
            };
          }),
          deferredPreferredHosts: [...deferred],
        };
      });

    for (const prefKey of deferredPreferredHosts) {
      hosts.wake(prefKey);
    }

    if (this.phase !== "open") {
      if (claimed.length > 0) {
        await this.releaseClaimedTriggerIds(
          host.key,
          claimed.map(({ row }) => row.id),
        );
      }
      return 0;
    }

    for (const { row, fencingEpoch, attempt } of claimed) {
      if (this.phase !== "open") break;
      const delivery: TriggerDelivery = {
        id: row.id,
        triggerId: row.trigger_id,
        scopeId: row.scope_id,
        idempotencyKey: row.idempotency_key,
        dueAt: new Date(row.due_at).toISOString(),
        kind: row.kind,
        targetKind: row.target_kind,
        epoch: row.epoch,
        sealedSpec: Buffer.from(row.sealed_spec).toString("base64"),
        fencingEpoch,
        requiredCapabilities: row.required_capabilities ?? [],
        attempt,
      };
      this.aheadTriggers.set(row.id, {
        scopeId: row.scope_id,
        fencingEpoch,
      });
      const scopeId = row.scope_id;
      const requiredCaps = row.required_capabilities ?? [];
      const prevTimer = this.triggerLeaseTimers.get(row.id);
      if (prevTimer) clearTimeout(prevTimer);
      const timer = setTimeout(() => {
        this.triggerLeaseTimers.delete(row.id);
        if (this.aheadTriggers.has(row.id)) {
          hosts.wakeScope(scopeId, null, requiredCaps, host.key);
        }
      }, options.leaseMs + 25);
      this.triggerLeaseTimers.set(row.id, timer);
      this.send({ type: "trigger_delivery", delivery });
    }
    return claimed.length;
  }

  private async deliverLegacy(host: Host, room: number): Promise<number> {
    const { db, options } = this.context;
    const inFlightIds = [...this.ahead.keys()];
    const rows = await db
      .selectFrom("hook_deliveries")
      .select([
        "id",
        "hook_id",
        "received_at",
        "method",
        "headers",
        "query",
        "body",
      ])
      .where("host_key", "=", host.key)
      .where("scope_id", "is", null)
      .where("expires_at", ">", sql<Date>`now()`)
      .where(
        "received_at",
        ">",
        sql<Date>`now() - make_interval(secs => ${options.keptMs / 1000})`,
      )
      .where((eb) =>
        eb.or([
          eb("retry_at", "is", null),
          eb("retry_at", "<=", sql<Date>`now()`),
        ]),
      )
      .$if(inFlightIds.length > 0, (query) =>
        query.where("id", "not in", inFlightIds),
      )
      .orderBy("id")
      .limit(room)
      .execute();
    for (const row of rows) {
      if (this.phase !== "open") return rows.length;
      const delivery: HookDelivery = {
        id: row.id,
        hook: row.hook_id,
        receivedAt: row.received_at.toISOString(),
        method: row.method,
        headers: row.headers,
        query: row.query,
        body: row.body.toString("base64"),
      };
      this.ahead.set(row.id, { scopeId: null, fencingEpoch: undefined });
      this.send({ type: "delivery", delivery });
    }
    return rows.length;
  }

  /** Wakes the connection when the soonest retry or another host's lease expiration is due. */
  private async wakeForRetries(host: Host) {
    const { db } = this.context;
    const scopeList = [...host.scopeIds];
    const [
      legacyDue,
      scopeRetryDue,
      scopeLeaseDue,
      triggerRetryDue,
      triggerLeaseDue,
    ] = await Promise.all([
      db
        .selectFrom("hook_deliveries")
        .select((eb) => eb.fn.min("retry_at").as("due"))
        .where("host_key", "=", host.key)
        .where("scope_id", "is", null)
        .where("retry_at", ">", sql<Date>`now()`)
        .executeTakeFirst(),
      scopeList.length > 0
        ? db
            .selectFrom("hook_deliveries")
            .select((eb) => eb.fn.min("retry_at").as("due"))
            .where("scope_id", "in", scopeList)
            .where("status", "in", ["queued", "waiting_capability"])
            .where("retry_at", ">", sql<Date>`now()`)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("hook_deliveries")
            .select((eb) => eb.fn.min("lease_until").as("due"))
            .where("scope_id", "in", scopeList)
            .where("status", "=", "leased")
            .where("lease_until", ">", sql<Date>`now()`)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("trigger_deliveries")
            .select((eb) => eb.fn.min("retry_at").as("due"))
            .where("scope_id", "in", scopeList)
            .where("status", "in", ["queued", "waiting_capability"])
            .where("retry_at", ">", sql<Date>`now()`)
            .executeTakeFirst()
        : Promise.resolve(undefined),
      scopeList.length > 0
        ? db
            .selectFrom("trigger_deliveries")
            .select((eb) => eb.fn.min("lease_until").as("due"))
            .where("scope_id", "in", scopeList)
            .where("status", "=", "leased")
            .where("lease_until", ">", sql<Date>`now()`)
            .executeTakeFirst()
        : Promise.resolve(undefined),
    ]);

    const candidates = [
      legacyDue?.due,
      scopeRetryDue?.due,
      scopeLeaseDue?.due,
      triggerRetryDue?.due,
      triggerLeaseDue?.due,
    ]
      .filter((d): d is Date => d !== null && d !== undefined)
      .map((d) => new Date(d).getTime());

    clearTimeout(this.retryTimer);
    if (candidates.length === 0) return;
    const earliest = Math.min(...candidates);
    const wait = Math.max(10, earliest - Date.now() + 10);
    this.retryTimer = setTimeout(() => this.wake(host), wait);
  }

  private async finishScopeDelivery(
    host: Host,
    id: string,
    scopeId: string,
    handled: boolean,
    fencingEpoch: number | undefined,
  ) {
    if (fencingEpoch === undefined) return;
    const { db, hosts, options } = this.context;
    if (handled) {
      await db
        .updateTable("hook_deliveries")
        .set({
          status: "acked",
          lease_holder_host_key: null,
          lease_until: null,
          sealed_payload: null,
          headers: "[]",
          query: "",
          body: Buffer.alloc(0),
        })
        .where("id", "=", id)
        .where("scope_id", "=", scopeId)
        .where("status", "=", "leased")
        .where("lease_holder_host_key", "=", host.key)
        .where("fencing_epoch", "=", fencingEpoch)
        .execute();
      return;
    }

    const row = await db
      .selectFrom("hook_deliveries")
      .select(["attempts", "required_capabilities"])
      .where("id", "=", id)
      .where("scope_id", "=", scopeId)
      .where("status", "=", "leased")
      .where("lease_holder_host_key", "=", host.key)
      .where("fencing_epoch", "=", fencingEpoch)
      .executeTakeFirst();
    if (!row) return;

    const nextAttempts = row.attempts + 1;
    if (nextAttempts >= options.maxAttempts) {
      await db
        .updateTable("hook_deliveries")
        .set({
          status: "dead_letter",
          attempts: nextAttempts,
          lease_holder_host_key: null,
          lease_until: null,
        })
        .where("id", "=", id)
        .where("status", "=", "leased")
        .where("lease_holder_host_key", "=", host.key)
        .where("fencing_epoch", "=", fencingEpoch)
        .execute();
      return;
    }

    const otherCapableOnline = hosts.hasCapableHost(
      scopeId,
      row.required_capabilities,
      host.key,
    );
    const anyCapableOnline =
      otherCapableOnline ||
      hosts.hasCapableHost(scopeId, row.required_capabilities);

    const { firstRetryMs, lastRetryMs } = options;
    await db
      .updateTable("hook_deliveries")
      .set({
        status: anyCapableOnline ? "queued" : "waiting_capability",
        attempts: nextAttempts,
        lease_holder_host_key: null,
        lease_until: null,
        retry_at: otherCapableOnline
          ? sql<Date>`now()`
          : anyCapableOnline
            ? sql<Date>`now() + make_interval(secs => least(${lastRetryMs / 1000}, ${firstRetryMs / 1000} * power(2, ${row.attempts})))`
            : null,
      })
      .where("id", "=", id)
      .where("status", "=", "leased")
      .where("lease_holder_host_key", "=", host.key)
      .where("fencing_epoch", "=", fencingEpoch)
      .execute();

    if (otherCapableOnline) {
      hosts.wakeScope(scopeId, null, row.required_capabilities, host.key);
    }
  }

  private async forgetLegacy(host: Host, id: string) {
    await this.context.db
      .deleteFrom("hook_deliveries")
      .where("id", "=", id)
      .where("host_key", "=", host.key)
      .where("scope_id", "is", null)
      .execute();
  }

  /** Holds a legacy request back for a while, longer each time the host could not handle it. */
  private async laterLegacy(host: Host, id: string) {
    const { firstRetryMs, lastRetryMs } = this.context.options;
    await this.context.db
      .updateTable("hook_deliveries")
      .set((eb) => ({
        attempts: eb("attempts", "+", 1),
        retry_at: sql<Date>`now() + make_interval(secs => least(${lastRetryMs / 1000}, ${firstRetryMs / 1000} * power(2, attempts)))`,
      }))
      .where("id", "=", id)
      .where("host_key", "=", host.key)
      .where("scope_id", "is", null)
      .execute();
  }

  private async releaseClaimedIds(hostKey: string, ids: string[]) {
    if (ids.length === 0) return;
    const { db, hosts } = this.context;
    const released = await db
      .updateTable("hook_deliveries")
      .set({
        status: "queued",
        lease_holder_host_key: null,
        lease_until: null,
      })
      .where("id", "in", ids)
      .where("lease_holder_host_key", "=", hostKey)
      .where("status", "=", "leased")
      .returning(["id", "scope_id", "required_capabilities"])
      .execute();

    const waitingIds: string[] = [];
    const scopesToWake = new Set<string>();
    for (const row of released) {
      if (!row.scope_id) continue;
      if (hosts.hasCapableHost(row.scope_id, row.required_capabilities)) {
        scopesToWake.add(row.scope_id);
      } else {
        waitingIds.push(row.id);
      }
    }
    if (waitingIds.length > 0) {
      await db
        .updateTable("hook_deliveries")
        .set({ status: "waiting_capability" })
        .where("id", "in", waitingIds)
        .where("status", "=", "queued")
        .execute();
    }
    for (const scopeId of scopesToWake) {
      hosts.wakeScope(scopeId);
    }
  }

  private async finishTriggerDelivery(
    host: Host,
    id: string,
    scopeId: string,
    handled: boolean,
    fencingEpoch: number | undefined,
  ) {
    if (fencingEpoch === undefined) return;
    const { db, hosts, options } = this.context;
    if (handled) {
      await db
        .updateTable("trigger_deliveries")
        .set({
          status: "acked",
          acked_at: sql<Date>`now()`,
          lease_holder_host_key: null,
          lease_until: null,
        })
        .where("id", "=", id)
        .where("scope_id", "=", scopeId)
        .where("status", "=", "leased")
        .where("lease_holder_host_key", "=", host.key)
        .where("fencing_epoch", "=", fencingEpoch)
        .execute();
      return;
    }

    const row = await db
      .selectFrom("trigger_deliveries")
      .select(["attempts", "required_capabilities"])
      .where("id", "=", id)
      .where("scope_id", "=", scopeId)
      .where("status", "=", "leased")
      .where("lease_holder_host_key", "=", host.key)
      .where("fencing_epoch", "=", fencingEpoch)
      .executeTakeFirst();
    if (!row) return;

    if (row.attempts >= options.maxAttempts) {
      await db
        .updateTable("trigger_deliveries")
        .set({
          status: "dead_letter",
          lease_holder_host_key: null,
          lease_until: null,
        })
        .where("id", "=", id)
        .where("status", "=", "leased")
        .where("lease_holder_host_key", "=", host.key)
        .where("fencing_epoch", "=", fencingEpoch)
        .execute();
      return;
    }

    const otherCapableOnline = hosts.hasCapableHost(
      scopeId,
      row.required_capabilities,
      host.key,
    );
    const anyCapableOnline =
      otherCapableOnline ||
      hosts.hasCapableHost(scopeId, row.required_capabilities);

    const { firstRetryMs, lastRetryMs } = options;
    const backoffExponent = Math.max(0, row.attempts - 1);
    await db
      .updateTable("trigger_deliveries")
      .set({
        status: anyCapableOnline ? "queued" : "waiting_capability",
        lease_holder_host_key: null,
        lease_until: null,
        retry_at: otherCapableOnline
          ? sql<Date>`now()`
          : anyCapableOnline
            ? sql<Date>`now() + make_interval(secs => least(${lastRetryMs / 1000}, ${firstRetryMs / 1000} * power(2, ${backoffExponent})))`
            : sql<Date>`now()`,
      })
      .where("id", "=", id)
      .where("status", "=", "leased")
      .where("lease_holder_host_key", "=", host.key)
      .where("fencing_epoch", "=", fencingEpoch)
      .execute();

    if (otherCapableOnline) {
      hosts.wakeScope(scopeId, null, row.required_capabilities, host.key);
    }
  }

  private async releaseClaimedTriggerIds(hostKey: string, ids: string[]) {
    if (ids.length === 0) return;
    const { db, hosts } = this.context;
    const released = await db
      .updateTable("trigger_deliveries")
      .set({
        status: "queued",
        lease_holder_host_key: null,
        lease_until: null,
        retry_at: sql<Date>`now()`,
      })
      .where("id", "in", ids)
      .where("lease_holder_host_key", "=", hostKey)
      .where("status", "=", "leased")
      .returning(["id", "scope_id", "required_capabilities"])
      .execute();

    const waitingIds: string[] = [];
    const scopesToWake = new Set<string>();
    for (const row of released) {
      if (hosts.hasCapableHost(row.scope_id, row.required_capabilities)) {
        scopesToWake.add(row.scope_id);
      } else {
        waitingIds.push(row.id);
      }
    }
    if (waitingIds.length > 0) {
      await db
        .updateTable("trigger_deliveries")
        .set({ status: "waiting_capability" })
        .where("id", "in", waitingIds)
        .where("status", "=", "queued")
        .execute();
    }
    for (const scopeId of scopesToWake) {
      hosts.wakeScope(scopeId);
    }
  }

  protected closed() {
    clearTimeout(this.retryTimer);
    for (const timer of this.leaseTimers.values()) clearTimeout(timer);
    this.leaseTimers.clear();
    for (const timer of this.triggerLeaseTimers.values()) clearTimeout(timer);
    this.triggerLeaseTimers.clear();
    const inFlightScoped = [...this.ahead.entries()]
      .filter(([, entry]) => entry.scopeId !== null)
      .map(([id]) => id);
    const inFlightTriggers = [...this.aheadTriggers.keys()];
    this.ahead.clear();
    this.aheadTriggers.clear();
    if (this.member) {
      const disconnected = this.member;
      this.context.hosts.remove(disconnected);
      if (inFlightScoped.length > 0) {
        const work = this.releaseClaimedIds(
          disconnected.key,
          inFlightScoped,
        ).catch((error: unknown) =>
          this.context.log.warn(
            { err: error, hostKey: disconnected.key },
            "releasing leased webhook deliveries after disconnect failed",
          ),
        );
        this.context.trackCleanup?.(work);
      }
      if (inFlightTriggers.length > 0) {
        const work = this.releaseClaimedTriggerIds(
          disconnected.key,
          inFlightTriggers,
        ).catch((error: unknown) =>
          this.context.log.warn(
            { err: error, hostKey: disconnected.key },
            "releasing leased trigger deliveries after disconnect failed",
          ),
        );
        this.context.trackCleanup?.(work);
      }
    }
  }
}
