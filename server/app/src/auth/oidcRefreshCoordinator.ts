import type { StorageLike } from "./oidcPayload.ts";

export interface LockManagerLike {
  request<T>(
    name: string,
    options: { mode: "exclusive" },
    callback: () => Promise<T>,
  ): Promise<T>;
}

export interface BroadcastChannelLike {
  onmessage: ((event: { data: unknown }) => void) | null;
  postMessage(message: unknown): void;
  close(): void;
}

export interface StorageEventLike {
  key: string | null;
  newValue: string | null;
}

export type OidcRefreshOutcome =
  | {
      kind: "ok";
      rawPayload: unknown;
      accessToken: string;
      expiresAtMs: number;
    }
  | { kind: "unauthorized" }
  | { kind: "error" };

export interface ParsedTokenSummary {
  accessToken: string;
  expiresAtMs: number;
}

export interface OidcRefreshCoordinatorOptions {
  /** Unique key per refresh endpoint so separate servers never collide. */
  scopeKey: string;
  refreshSkewMs?: number;
  adoptWaitMs?: number;
  fallbackLockTtlMs?: number;
  fallbackPollMs?: number;
  fallbackClaimDelayMs?: number;
  tabId?: string;
  now?: () => number;
  getCurrentToken: () => { token: string; expiresAtMs: number } | null;
  parsePayload: (raw: unknown) => ParsedTokenSummary | null;
  fetchRefresh: () => Promise<OidcRefreshOutcome>;
  onAdoptPayload: (raw: unknown) => void;
  onSignedOut: () => void;
  locks?: LockManagerLike | null;
  createChannel?: (name: string) => BroadcastChannelLike | null;
  storage?: StorageLike | null;
  subscribeStorage?: (
    listener: (event: StorageEventLike) => void,
  ) => () => void;
}

type ChannelMessage =
  | {
      type: "refreshed";
      senderId: string;
      refreshedAt: number;
      expiresAtMs: number;
      rawPayload: unknown;
    }
  | {
      type: "signed-out";
      senderId: string;
      signedOutAt: number;
    }
  | {
      type: "request-token";
      senderId: string;
    };

interface SharedMeta {
  senderId: string;
  refreshedAt?: number;
  expiresAtMs?: number;
  signedOutAt?: number;
}

interface FallbackLockRecord {
  owner: string;
  expiresAt: number;
}

const DEFAULT_REFRESH_SKEW_MS = 60_000;
const DEFAULT_ADOPT_WAIT_MS = 150;
const DEFAULT_FALLBACK_LOCK_TTL_MS = 10_000;
const DEFAULT_FALLBACK_POLL_MS = 40;
const DEFAULT_FALLBACK_CLAIM_DELAY_MS = 10;

function randomTabId(): string {
  if (
    typeof crypto !== "undefined" &&
    typeof crypto.randomUUID === "function"
  ) {
    return crypto.randomUUID();
  }
  return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function defaultLocks(): LockManagerLike | null {
  if (typeof navigator === "undefined" || !navigator.locks) return null;
  return navigator.locks as LockManagerLike;
}

function defaultCreateChannel(name: string): BroadcastChannelLike | null {
  if (typeof BroadcastChannel === "undefined") return null;
  try {
    const channel = new BroadcastChannel(name);
    let handler: ((event: { data: unknown }) => void) | null = null;
    return {
      get onmessage() {
        return handler;
      },
      set onmessage(next) {
        handler = next;
        channel.onmessage = next ? (event) => next({ data: event.data }) : null;
      },
      postMessage(message: unknown) {
        channel.postMessage(message);
      },
      close() {
        channel.close();
      },
    };
  } catch {
    return null;
  }
}

function defaultStorage(): StorageLike | null {
  if (typeof localStorage === "undefined") return null;
  try {
    return localStorage;
  } catch {
    return null;
  }
}

function defaultSubscribeStorage(
  listener: (event: StorageEventLike) => void,
): () => void {
  if (
    typeof window === "undefined" ||
    typeof window.addEventListener !== "function"
  ) {
    return () => undefined;
  }
  const handler = (event: StorageEvent) => {
    listener({ key: event.key, newValue: event.newValue });
  };
  window.addEventListener("storage", handler);
  return () => window.removeEventListener("storage", handler);
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function parseMeta(raw: string | null): SharedMeta | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (typeof parsed.senderId !== "string" || !parsed.senderId) return null;
    const meta: SharedMeta = { senderId: parsed.senderId };
    if (
      typeof parsed.refreshedAt === "number" &&
      Number.isFinite(parsed.refreshedAt)
    ) {
      meta.refreshedAt = parsed.refreshedAt;
    }
    if (
      typeof parsed.expiresAtMs === "number" &&
      Number.isFinite(parsed.expiresAtMs)
    ) {
      meta.expiresAtMs = parsed.expiresAtMs;
    }
    if (
      typeof parsed.signedOutAt === "number" &&
      Number.isFinite(parsed.signedOutAt)
    ) {
      meta.signedOutAt = parsed.signedOutAt;
    }
    return meta;
  } catch {
    return null;
  }
}

function parseFallbackLock(raw: string | null): FallbackLockRecord | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (
      typeof parsed.owner === "string" &&
      parsed.owner &&
      typeof parsed.expiresAt === "number" &&
      Number.isFinite(parsed.expiresAt)
    ) {
      return { owner: parsed.owner, expiresAt: parsed.expiresAt };
    }
    return null;
  } catch {
    return null;
  }
}

function isChannelMessage(value: unknown): value is ChannelMessage {
  if (typeof value !== "object" || value === null) return false;
  const msg = value as Record<string, unknown>;
  if (typeof msg.senderId !== "string" || !msg.senderId) return false;
  if (msg.type === "request-token") return true;
  if (
    msg.type === "signed-out" &&
    typeof msg.signedOutAt === "number" &&
    Number.isFinite(msg.signedOutAt)
  ) {
    return true;
  }
  if (
    msg.type === "refreshed" &&
    typeof msg.refreshedAt === "number" &&
    Number.isFinite(msg.refreshedAt) &&
    typeof msg.expiresAtMs === "number" &&
    Number.isFinite(msg.expiresAtMs) &&
    "rawPayload" in msg
  ) {
    return true;
  }
  return false;
}

/**
 * Coordinates OIDC refresh-cookie rotations across browser tabs in the same origin.
 *
 * - Access tokens remain strictly in-memory (shared across tabs only over in-memory
 *   `BroadcastChannel`, never persisted to `localStorage`).
 * - Refresh requests serialize across tabs via `navigator.locks` (with a `localStorage`
 *   lease fallback when Web Locks are unavailable) so concurrent tabs never race rotating
 *   refresh cookies or trigger `refresh_token_reused` family revocation.
 */
export class OidcRefreshCoordinator {
  private readonly lockName: string;
  private readonly metaStorageKey: string;
  private readonly fallbackLockKey: string;
  private readonly refreshSkewMs: number;
  private readonly adoptWaitMs: number;
  private readonly fallbackLockTtlMs: number;
  private readonly fallbackPollMs: number;
  private readonly fallbackClaimDelayMs: number;
  private readonly tabId: string;
  private readonly now: () => number;
  private readonly getCurrentToken: () => {
    token: string;
    expiresAtMs: number;
  } | null;
  private readonly parsePayload: (raw: unknown) => ParsedTokenSummary | null;
  private readonly fetchRefresh: () => Promise<OidcRefreshOutcome>;
  private readonly onAdoptPayload: (raw: unknown) => void;
  private readonly onSignedOut: () => void;
  private readonly locks: LockManagerLike | null;
  private readonly storage: StorageLike | null;
  private readonly channel: BroadcastChannelLike | null;
  private readonly unsubscribeStorage: () => void;

  private inFlight: Promise<string | null> | null = null;
  private lastRawPayload: unknown = null;
  private lastRefreshedAt = 0;
  private lastExpiresAtMs = 0;
  private lastSignedOutAt = 0;
  private closed = false;
  private waiters = new Set<() => void>();

  constructor(options: OidcRefreshCoordinatorOptions) {
    this.lockName = `sikemux:oidc:refresh:${options.scopeKey}`;
    const channelName = `sikemux:oidc:session:${options.scopeKey}`;
    this.metaStorageKey = `sikemux.oidc.meta.${options.scopeKey}`;
    this.fallbackLockKey = `sikemux.oidc.lock.${options.scopeKey}`;
    this.refreshSkewMs = options.refreshSkewMs ?? DEFAULT_REFRESH_SKEW_MS;
    this.adoptWaitMs = options.adoptWaitMs ?? DEFAULT_ADOPT_WAIT_MS;
    this.fallbackLockTtlMs =
      options.fallbackLockTtlMs ?? DEFAULT_FALLBACK_LOCK_TTL_MS;
    this.fallbackPollMs = options.fallbackPollMs ?? DEFAULT_FALLBACK_POLL_MS;
    this.fallbackClaimDelayMs =
      options.fallbackClaimDelayMs ?? DEFAULT_FALLBACK_CLAIM_DELAY_MS;
    this.tabId = options.tabId ?? randomTabId();
    this.now = options.now ?? Date.now;
    this.getCurrentToken = options.getCurrentToken;
    this.parsePayload = options.parsePayload;
    this.fetchRefresh = options.fetchRefresh;
    this.onAdoptPayload = options.onAdoptPayload;
    this.onSignedOut = options.onSignedOut;
    this.locks = options.locks !== undefined ? options.locks : defaultLocks();
    this.storage =
      options.storage !== undefined ? options.storage : defaultStorage();
    const createChannel = options.createChannel ?? defaultCreateChannel;
    this.channel = createChannel(channelName);
    if (this.channel) {
      this.channel.onmessage = (event) => this.handleChannelMessage(event.data);
    }
    const subscribe = options.subscribeStorage ?? defaultSubscribeStorage;
    this.unsubscribeStorage = subscribe((event) =>
      this.handleStorageEvent(event),
    );
  }

  /** Shares a session obtained outside `refresh()` (such as `/auth/callback` code exchange). */
  publishSession(rawPayload: unknown, expiresAtMs: number) {
    if (this.closed) return;
    const refreshedAt = this.now();
    this.lastRawPayload = rawPayload;
    this.lastRefreshedAt = refreshedAt;
    this.lastExpiresAtMs = expiresAtMs;
    this.writeMeta({ senderId: this.tabId, refreshedAt, expiresAtMs });
    this.postChannel({
      type: "refreshed",
      senderId: this.tabId,
      refreshedAt,
      expiresAtMs,
      rawPayload,
    });
  }

  /** Notifies sibling tabs that the session ended so they clear in-memory state immediately. */
  broadcastSignOut() {
    if (this.closed) return;
    const signedOutAt = this.now();
    this.lastRawPayload = null;
    this.lastExpiresAtMs = 0;
    this.lastSignedOutAt = signedOutAt;
    this.writeMeta({ senderId: this.tabId, signedOutAt });
    this.postChannel({
      type: "signed-out",
      senderId: this.tabId,
      signedOutAt,
    });
  }

  refresh({ skipCache = false }: { skipCache?: boolean } = {}): Promise<
    string | null
  > {
    if (this.closed) return Promise.resolve(null);
    if (this.inFlight) return this.inFlight;
    const attemptStartedAt = this.now();
    const work = this.withCrossTabLock(
      async () => {
        if (this.closed) return null;
        const reused = this.tryReuseFreshToken(attemptStartedAt, skipCache);
        if (reused !== null) return reused;

        if (this.wasSignedOutSince(attemptStartedAt)) {
          if (!this.closed) this.onSignedOut();
          return null;
        }

        if (await this.tryAdoptFromPeer(attemptStartedAt)) {
          if (this.closed) return null;
          const adopted = this.tryReuseFreshToken(attemptStartedAt, skipCache);
          if (adopted !== null) return adopted;
        }

        if (this.closed) return null;
        if (this.wasSignedOutSince(attemptStartedAt)) {
          this.onSignedOut();
          return null;
        }

        const outcome = await this.fetchRefresh();
        if (this.closed) return null;
        if (outcome.kind === "ok") {
          const refreshedAt = this.now();
          this.lastRawPayload = outcome.rawPayload;
          this.lastRefreshedAt = refreshedAt;
          this.lastExpiresAtMs = outcome.expiresAtMs;
          this.onAdoptPayload(outcome.rawPayload);
          this.writeMeta({
            senderId: this.tabId,
            refreshedAt,
            expiresAtMs: outcome.expiresAtMs,
          });
          this.postChannel({
            type: "refreshed",
            senderId: this.tabId,
            refreshedAt,
            expiresAtMs: outcome.expiresAtMs,
            rawPayload: outcome.rawPayload,
          });
          return outcome.accessToken;
        }
        if (outcome.kind === "unauthorized") {
          this.onSignedOut();
          this.broadcastSignOut();
        }
        return null;
      },
      () => null,
    ).finally(() => {
      this.inFlight = null;
    });
    this.inFlight = work;
    return work;
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.unsubscribeStorage();
    if (this.channel) {
      this.channel.onmessage = null;
      try {
        this.channel.close();
      } catch {
        /* ignore close errors */
      }
    }
    this.notifyWaiters();
  }

  private isTokenFresh(expiresAtMs: number): boolean {
    return expiresAtMs - this.now() > this.refreshSkewMs;
  }

  private tryReuseFreshToken(
    attemptStartedAt: number,
    skipCache: boolean,
  ): string | null {
    const current = this.getCurrentToken();
    if (!current || !this.isTokenFresh(current.expiresAtMs)) return null;
    if (!skipCache) return current.token;
    return this.lastRefreshedAt >= attemptStartedAt ? current.token : null;
  }

  private wasSignedOutSince(attemptStartedAt: number): boolean {
    if (this.lastSignedOutAt >= attemptStartedAt) return true;
    const meta = this.readMeta();
    return Boolean(
      meta?.signedOutAt !== undefined &&
      meta.senderId !== this.tabId &&
      meta.signedOutAt >= attemptStartedAt,
    );
  }

  private async tryAdoptFromPeer(attemptStartedAt: number): Promise<boolean> {
    if (!this.channel) return false;
    const meta = this.readMeta();
    const peerJustRefreshed = Boolean(
      meta &&
      meta.senderId !== this.tabId &&
      meta.refreshedAt !== undefined &&
      meta.refreshedAt >= attemptStartedAt &&
      meta.expiresAtMs !== undefined &&
      this.isTokenFresh(meta.expiresAtMs),
    );
    if (!peerJustRefreshed) return false;
    this.postChannel({ type: "request-token", senderId: this.tabId });
    await this.waitForPeerUpdate(attemptStartedAt, this.adoptWaitMs);
    return this.lastRefreshedAt >= attemptStartedAt;
  }

  private waitForPeerUpdate(
    attemptStartedAt: number,
    timeoutMs: number,
  ): Promise<void> {
    if (
      this.lastRefreshedAt >= attemptStartedAt ||
      this.lastSignedOutAt >= attemptStartedAt ||
      this.closed
    ) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.waiters.delete(onUpdate);
        resolve();
      };
      const onUpdate = () => {
        if (
          this.lastRefreshedAt >= attemptStartedAt ||
          this.lastSignedOutAt >= attemptStartedAt ||
          this.closed
        ) {
          done();
        }
      };
      const timer = setTimeout(done, timeoutMs);
      this.waiters.add(onUpdate);
    });
  }

  private notifyWaiters() {
    for (const waiter of [...this.waiters]) waiter();
  }

  private handleChannelMessage(raw: unknown) {
    if (this.closed || !isChannelMessage(raw)) return;
    if (raw.senderId === this.tabId) return;

    if (raw.type === "request-token") {
      if (this.lastRawPayload && this.isTokenFresh(this.lastExpiresAtMs)) {
        this.postChannel({
          type: "refreshed",
          senderId: this.tabId,
          refreshedAt: this.lastRefreshedAt,
          expiresAtMs: this.lastExpiresAtMs,
          rawPayload: this.lastRawPayload,
        });
      }
      return;
    }

    if (raw.type === "signed-out") {
      if (raw.signedOutAt >= this.lastSignedOutAt) {
        this.lastSignedOutAt = raw.signedOutAt;
        this.lastRawPayload = null;
        this.lastExpiresAtMs = 0;
        this.onSignedOut();
        this.notifyWaiters();
      }
      return;
    }

    if (raw.refreshedAt < this.lastRefreshedAt) return;
    const parsed = this.parsePayload(raw.rawPayload);
    if (!parsed || !this.isTokenFresh(parsed.expiresAtMs)) return;
    this.lastRawPayload = raw.rawPayload;
    this.lastRefreshedAt = raw.refreshedAt;
    this.lastExpiresAtMs = parsed.expiresAtMs;
    this.onAdoptPayload(raw.rawPayload);
    this.notifyWaiters();
  }

  private handleStorageEvent(event: StorageEventLike) {
    if (this.closed) return;
    if (event.key === this.fallbackLockKey) {
      this.notifyWaiters();
      return;
    }
    if (event.key !== this.metaStorageKey) return;
    const meta = parseMeta(event.newValue);
    if (!meta || meta.senderId === this.tabId) return;
    if (
      meta.signedOutAt !== undefined &&
      meta.signedOutAt >= this.lastSignedOutAt
    ) {
      this.lastSignedOutAt = meta.signedOutAt;
      this.lastRawPayload = null;
      this.lastExpiresAtMs = 0;
      this.onSignedOut();
    }
    this.notifyWaiters();
  }

  private postChannel(message: ChannelMessage) {
    if (!this.channel) return;
    try {
      this.channel.postMessage(message);
    } catch {
      /* ignore closed or detached channel */
    }
  }

  private readMeta(): SharedMeta | null {
    if (!this.storage) return null;
    try {
      return parseMeta(this.storage.getItem(this.metaStorageKey));
    } catch {
      return null;
    }
  }

  private writeMeta(meta: SharedMeta) {
    if (!this.storage) return;
    try {
      this.storage.setItem(this.metaStorageKey, JSON.stringify(meta));
    } catch {
      /* ignore storage quota or private mode errors */
    }
  }

  private async withCrossTabLock<T>(
    fn: () => Promise<T>,
    onClosed: () => T,
  ): Promise<T> {
    if (this.closed) return onClosed();
    if (this.locks) {
      let ranCallback = false;
      let outcome:
        { ok: true; value: T } | { ok: false; error: unknown } | undefined;
      try {
        await this.locks.request(
          this.lockName,
          { mode: "exclusive" },
          async () => {
            ranCallback = true;
            if (this.closed) {
              outcome = { ok: true, value: onClosed() };
              return;
            }
            try {
              outcome = { ok: true, value: await fn() };
            } catch (error) {
              outcome = { ok: false, error };
            }
          },
        );
      } catch {
        // Fall through to storage lock only when navigator.locks.request itself throws.
        if (!ranCallback) {
          return this.withStorageFallbackLock(fn, onClosed);
        }
      }
      if (outcome) {
        if (outcome.ok) return outcome.value;
        throw outcome.error;
      }
    }
    return this.withStorageFallbackLock(fn, onClosed);
  }

  private async withStorageFallbackLock<T>(
    fn: () => Promise<T>,
    onClosed: () => T,
  ): Promise<T> {
    if (this.closed) return onClosed();
    const storage = this.storage;
    if (!storage) return this.closed ? onClosed() : fn();

    let acquired = false;
    const deadline = this.now() + this.fallbackLockTtlMs;
    while (!this.closed) {
      try {
        const current = parseFallbackLock(
          storage.getItem(this.fallbackLockKey),
        );
        const now = this.now();
        if (
          !current ||
          current.expiresAt <= now ||
          current.owner === this.tabId
        ) {
          storage.setItem(
            this.fallbackLockKey,
            JSON.stringify({
              owner: this.tabId,
              expiresAt: now + this.fallbackLockTtlMs,
            }),
          );
          if (this.fallbackClaimDelayMs > 0) {
            await sleep(this.fallbackClaimDelayMs);
          }
          const verify = parseFallbackLock(
            storage.getItem(this.fallbackLockKey),
          );
          if (verify?.owner === this.tabId) {
            acquired = true;
            break;
          }
        }
      } catch {
        return this.closed ? onClosed() : fn();
      }
      if (this.now() >= deadline) break;
      await this.waitForFallbackTick(this.fallbackPollMs);
    }

    try {
      if (this.closed) return onClosed();
      return await fn();
    } finally {
      if (acquired) {
        try {
          const current = parseFallbackLock(
            storage.getItem(this.fallbackLockKey),
          );
          if (current?.owner === this.tabId) {
            storage.removeItem(this.fallbackLockKey);
          }
        } catch {
          /* ignore storage cleanup errors */
        }
      }
    }
  }

  private waitForFallbackTick(ms: number): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.waiters.delete(done);
        resolve();
      };
      const timer = setTimeout(done, ms);
      this.waiters.add(done);
    });
  }
}
