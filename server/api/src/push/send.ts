import type {
  ApnsEnvironment,
  LivePush,
  PushPlatform,
  PushResult,
} from "@sikemux/protocol";
import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { RateLimiter } from "../limits.ts";
import type { Logger } from "../log.ts";
import type {
  Delivery,
  PushMessage,
  PushProvider,
  PushProviders,
} from "./provider.ts";

export interface SystemAlertPush {
  userId: string;
  collapseId: string;
  title: string;
  body: string;
  ttlSeconds?: number;
  giveUpMs?: number;
}

export interface UserAlertResult {
  attempted: number;
  sent: number;
  failed: number;
  noToken: number;
}

interface PushLimits {
  /** Pushes a minute from one host to one phone. */
  perPair: number;
  /** Pushes a minute to one phone, from all its hosts together. */
  perPhone: number;
  /** Waits before each retry of a push the platform asked to have retried. */
  retryDelaysMs: readonly number[];
  /** A push is given up this long after it arrived, even if it has not expired. */
  giveUpMs: number;
  /** The longest Retry-After the sender honours; a longer one gives up instead. */
  maxRetryAfterMs: number;
  /** How many pushes, by id, are remembered so one sent again is answered without going out twice. */
  remembered: number;
}

const PUSH_LIMITS: PushLimits = {
  perPair: 30,
  perPhone: 120,
  retryDelaysMs: [1_000, 2_000, 4_000],
  giveUpMs: 60_000,
  maxRetryAfterMs: 30_000,
  remembered: 20_000,
};

/** Results worth trying again rather than answering a repeat with. */
const PASSING: ReadonlySet<PushResult> = new Set(["throttled", "failed"]);

/** A token that failed this many times in a row, with no success in 30 days, is deleted. */
const FAILURES_BEFORE_FORGETTING = 20;
const OK_FLUSH_MS = 30_000;
const OK_PENDING_MAX = 50_000;

interface Sender {
  userId: string;
  key: string;
}

export interface PusherOptions {
  db: Kysely<Tables>;
  log: Logger;
  limiter: RateLimiter;
  providers: PushProviders;
  limits?: Partial<PushLimits>;
  flushMs?: number;
  now?: () => number;
  sleep?: (ms: number) => Promise<void>;
}

const sleep = (ms: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, ms));

/** Passes hosts' sealed notifications to the platform that reaches each phone. */
export class Pusher {
  private readonly db: Kysely<Tables>;
  private readonly log: Logger;
  private readonly limiter: RateLimiter;
  private readonly providers: PushProviders;
  private readonly limits: PushLimits;
  private readonly now: () => number;
  private readonly sleep: (ms: number) => Promise<void>;
  /** By sender and push id, oldest first, until each push expires. */
  private readonly answered = new Map<
    string,
    { result: Promise<PushResult>; expiresAt: number }
  >();
  private pendingOk = new Map<
    string,
    { deviceKey: string; token: string; at: Date }
  >();
  private flushTimer: NodeJS.Timeout | undefined;
  private flushing: Promise<void> = Promise.resolve();

  constructor(options: PusherOptions) {
    this.db = options.db;
    this.log = options.log.child({ push: true });
    this.limiter = options.limiter;
    this.providers = options.providers;
    this.limits = { ...PUSH_LIMITS, ...options.limits };
    this.now = options.now ?? Date.now;
    this.sleep = options.sleep ?? sleep;
    const flushMs = options.flushMs ?? OK_FLUSH_MS;
    if (flushMs > 0) {
      this.flushTimer = setInterval(() => void this.flush(), flushMs);
      this.flushTimer.unref();
    }
  }

  flush(): Promise<void> {
    this.flushing = this.flushing.then(() => this.writeOk());
    return this.flushing;
  }

  async stop(): Promise<void> {
    clearInterval(this.flushTimer);
    this.flushTimer = undefined;
    await this.flush();
  }

  private queueOk(deviceKey: string, token: string) {
    const key = `${deviceKey}\0${token}`;
    if (this.pendingOk.size >= OK_PENDING_MAX && !this.pendingOk.has(key))
      return;
    this.pendingOk.set(key, { deviceKey, token, at: new Date(this.now()) });
  }

  private async writeOk() {
    if (this.pendingOk.size === 0) return;
    const batch = this.pendingOk;
    this.pendingOk = new Map();
    const deviceKeys: string[] = [];
    const tokens: string[] = [];
    const times: Date[] = [];
    for (const entry of batch.values()) {
      deviceKeys.push(entry.deviceKey);
      tokens.push(entry.token);
      times.push(entry.at);
    }
    try {
      await sql`
        update push_tokens
        set last_ok_at = greatest(coalesce(push_tokens.last_ok_at, v.ok_at), v.ok_at),
            failures = 0
        from unnest(${deviceKeys}::text[], ${tokens}::text[], ${times}::timestamptz[])
          as v(device_key, token, ok_at)
        where push_tokens.device_key = v.device_key
          and push_tokens.token = v.token`.execute(this.db);
    } catch (error) {
      for (const [key, entry] of batch) {
        const newer = this.pendingOk.get(key);
        if (
          (!newer || newer.at < entry.at) &&
          (this.pendingOk.has(key) || this.pendingOk.size < OK_PENDING_MAX)
        )
          this.pendingOk.set(key, entry);
      }
      this.log.warn({ err: error }, "could not flush push_tokens.last_ok_at");
    }
  }

  /**
   * A host that lost its connection before the answer sends the push again with the same id;
   * that gets the first one's answer instead of reaching the phone twice.
   */
  push(sender: Sender, push: LivePush): Promise<PushResult> {
    if (!push.id) return this.deliver(sender, push);
    const id = `${sender.key}:${push.id}`;
    const earlier = this.answered.get(id);
    if (earlier && earlier.expiresAt > this.now()) {
      this.log.info(
        { from: sender.key.slice(0, 8), to: push.to.slice(0, 8) },
        "pushed already",
      );
      return earlier.result;
    }
    const result = this.deliver(sender, push);
    this.answered.delete(id);
    this.answered.set(id, { result, expiresAt: Date.parse(push.expiresAt) });
    for (const oldest of this.answered.keys()) {
      if (this.answered.size <= this.limits.remembered) break;
      this.answered.delete(oldest);
    }
    const forget = () => {
      if (this.answered.get(id)?.result === result) this.answered.delete(id);
    };
    result.then((answer) => {
      if (PASSING.has(answer)) forget();
    }, forget);
    return result;
  }

  private async deliver(sender: Sender, push: LivePush): Promise<PushResult> {
    const started = this.now();
    const expiresAt = Date.parse(push.expiresAt);
    const facts = {
      from: sender.key.slice(0, 8),
      to: push.to.slice(0, 8),
      kind: push.kind,
      bytes: push.blob.length,
    };
    const finish = (
      result: PushResult,
      detail: Record<string, unknown> = {},
    ) => {
      this.log.info(
        { ...facts, ...detail, result, ms: this.now() - started },
        "pushed",
      );
      return result;
    };

    if (!(expiresAt > started)) return finish("expired");

    const target = await this.target(sender, push.to);
    if (!target) return finish("not_allowed");
    const activity = push.kind === "activity" || push.kind === "activity_end";
    const apnsActivity = activity && target.phonePlatform === "ios";
    const platform = apnsActivity
      ? "apns"
      : activity
        ? target.platform === "fcm"
          ? "fcm"
          : null
        : target.platform;
    const token = apnsActivity ? push.activityToken : target.token;
    if (!token || !platform)
      return finish(apnsActivity ? "not_set_up" : "no_token");

    if (
      !this.limiter.allow(
        `push-pair:${sender.key}:${push.to}`,
        this.limits.perPair,
      ) ||
      !this.limiter.allow(`push-phone:${push.to}`, this.limits.perPhone)
    )
      return finish("throttled", { platform });

    const provider = this.providers[platform];
    if (!provider) return finish("not_set_up", { platform });

    const giveUpAt = Math.min(expiresAt, started + this.limits.giveUpMs);
    const { delivery, attempts } = await this.sendWithRetries(
      provider,
      () => ({
        token,
        kind: push.kind,
        sentAt: started,
        collapseId: push.collapseId,
        blob: push.blob,
        ttlSeconds: (expiresAt - this.now()) / 1000,
        ...(target.apns_environment
          ? { apnsEnvironment: target.apns_environment }
          : {}),
      }),
      giveUpAt,
    );

    const detail = {
      platform,
      attempts,
      ...(delivery.outcome === "sent" ? {} : { why: delivery.reason }),
    };
    if (apnsActivity)
      return finish(
        delivery.outcome === "sent"
          ? "sent"
          : delivery.outcome === "dead"
            ? "no_token"
            : "failed",
        detail,
      );
    const outcome = await this.recordDeliveryOutcome(push.to, token, delivery);
    return finish(outcome.result, {
      ...detail,
      ...(outcome.forgot ? { forgot: true } : {}),
    });
  }

  /**
   * Sends a server-originated plaintext alert (such as an offline push reminder) to all
   * registered mobile client devices of `alert.userId`, reusing platform retry & token hygiene.
   */
  async sendUserAlert(alert: SystemAlertPush): Promise<UserAlertResult> {
    const started = this.now();
    const ttlSeconds = Math.max(1, Math.floor(alert.ttlSeconds ?? 3600));
    const expiresAt = started + ttlSeconds * 1000;
    const giveUpMs = Math.max(1, alert.giveUpMs ?? this.limits.giveUpMs);
    const targets = await this.db
      .selectFrom("devices as phone")
      .innerJoin("users", "users.id", "phone.user_id")
      .innerJoin("push_tokens", "push_tokens.device_key", "phone.key")
      .select([
        "phone.key as deviceKey",
        "push_tokens.platform",
        "push_tokens.token",
        "push_tokens.apns_environment",
      ])
      .where("phone.user_id", "=", alert.userId)
      .where("phone.role", "=", "client")
      .where("users.deleted_at", "is", null)
      .where("users.frozen_at", "is", null)
      .execute();

    if (targets.length === 0) {
      return { attempted: 0, sent: 0, failed: 0, noToken: 0 };
    }

    let sent = 0;
    let failed = 0;
    let noToken = 0;

    await Promise.all(
      targets.map(
        async (target: {
          deviceKey: string;
          platform: PushPlatform;
          token: string;
          apns_environment: ApnsEnvironment | null;
        }) => {
          if (
            !this.limiter.allow(
              `push-phone:${target.deviceKey}`,
              this.limits.perPhone,
            )
          ) {
            failed += 1;
            this.log.info(
              {
                to: target.deviceKey.slice(0, 8),
                platform: target.platform,
                result: "throttled",
                systemAlert: true,
              },
              "pushed reminder",
            );
            return;
          }
          const provider = this.providers[target.platform];
          if (!provider) {
            failed += 1;
            this.log.info(
              {
                to: target.deviceKey.slice(0, 8),
                platform: target.platform,
                result: "not_set_up",
                systemAlert: true,
              },
              "pushed reminder",
            );
            return;
          }
          const giveUpAt = Math.min(expiresAt, started + giveUpMs);
          const { delivery, attempts } = await this.sendWithRetries(
            provider,
            () => ({
              token: target.token,
              kind: "alert",
              sentAt: started,
              collapseId: alert.collapseId,
              blob: "",
              alert: { title: alert.title, body: alert.body },
              ttlSeconds: Math.max(1, (expiresAt - this.now()) / 1000),
              ...(target.apns_environment
                ? { apnsEnvironment: target.apns_environment }
                : {}),
            }),
            giveUpAt,
          );
          const outcome = await this.recordDeliveryOutcome(
            target.deviceKey,
            target.token,
            delivery,
          );
          if (outcome.result === "sent") sent += 1;
          else if (outcome.result === "no_token") noToken += 1;
          else failed += 1;
          this.log.info(
            {
              to: target.deviceKey.slice(0, 8),
              platform: target.platform,
              attempts,
              result: outcome.result,
              ...(outcome.forgot ? { forgot: true } : {}),
              ...(delivery.outcome === "sent" ? {} : { why: delivery.reason }),
              ms: this.now() - started,
              systemAlert: true,
            },
            "pushed reminder",
          );
        },
      ),
    );

    return { attempted: targets.length, sent, failed, noToken };
  }

  private async sendWithRetries(
    provider: PushProvider,
    buildMessage: () => PushMessage,
    giveUpAt: number,
  ): Promise<{ delivery: Delivery; attempts: number }> {
    let delivery: Delivery;
    let attempt = 0;
    for (;;) {
      delivery = await provider.send(buildMessage());
      if (delivery.outcome !== "retry") break;
      const wait =
        delivery.afterMs ?? this.limits.retryDelaysMs[attempt] ?? Infinity;
      if (
        attempt >= this.limits.retryDelaysMs.length ||
        wait > this.limits.maxRetryAfterMs ||
        this.now() + wait >= giveUpAt
      )
        break;
      attempt += 1;
      await this.sleep(wait);
    }
    return { delivery, attempts: attempt + 1 };
  }

  private async recordDeliveryOutcome(
    deviceKey: string,
    token: string,
    delivery: Delivery,
  ): Promise<{ result: PushResult; forgot?: boolean }> {
    switch (delivery.outcome) {
      case "sent":
        this.queueOk(deviceKey, token);
        return { result: "sent" };
      case "dead":
        this.pendingOk.delete(`${deviceKey}\0${token}`);
        await this.db
          .deleteFrom("push_tokens")
          .where("device_key", "=", deviceKey)
          .where("token", "=", token)
          .execute();
        return { result: "no_token", forgot: true };
      case "retry":
      case "failed":
        this.pendingOk.delete(`${deviceKey}\0${token}`);
        await this.countFailure(deviceKey, token);
        return { result: "failed" };
    }
  }

  /** The phone and its token, when the sender is a host and the phone a client on one account. */
  private async target(sender: Sender, phone: string) {
    const row = await this.db
      .selectFrom("devices as phone")
      .leftJoin("push_tokens", "push_tokens.device_key", "phone.key")
      .select([
        "push_tokens.platform",
        "push_tokens.token",
        "push_tokens.apns_environment",
        "phone.platform as phonePlatform",
      ])
      .where("phone.key", "=", phone)
      .where("phone.role", "=", "client")
      .where("phone.user_id", "=", sender.userId)
      .where(({ exists, selectFrom }) =>
        exists(
          selectFrom("devices as host")
            .select("host.key")
            .where("host.key", "=", sender.key)
            .where("host.role", "=", "host")
            .where("host.user_id", "=", sender.userId),
        ),
      )
      .executeTakeFirst();
    return row;
  }

  private async countFailure(phone: string, token: string) {
    await this.db.transaction().execute(async (trx) => {
      await trx
        .updateTable("push_tokens")
        .set({ failures: sql<number>`failures + 1` })
        .where("device_key", "=", phone)
        .where("token", "=", token)
        .execute();
      await trx
        .deleteFrom("push_tokens")
        .where("device_key", "=", phone)
        .where("failures", ">=", FAILURES_BEFORE_FORGETTING)
        .where((eb) =>
          eb.or([
            eb("last_ok_at", "is", null),
            eb("last_ok_at", "<", sql<Date>`now() - interval '30 days'`),
          ]),
        )
        .execute();
    });
  }
}
