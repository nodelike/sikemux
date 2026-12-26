import type { HookServerMessage } from "@sikemux/protocol";

export interface HookHost {
  readonly userId: string;
  readonly key: string;
  readonly scopeIds: ReadonlySet<string>;
  readonly capabilities: ReadonlySet<string>;
  readonly priority: number;
  /** Look for requests to send. */
  wake(): void;
  /** Send an asynchronous server event (e.g. capability-waiting notification) to this host. */
  notify(message: HookServerMessage): void;
  /** Close if the host has no webhooks and nothing waiting. */
  checkIdle(): void;
  replaced(): void;
  removed(): void;
  bye(reconnectAfterMs: number): void;
}

export function satisfiesCapabilities(
  host: Pick<HookHost, "capabilities">,
  required: readonly string[],
): boolean {
  for (const cap of required) {
    if (!host.capabilities.has(cap)) return false;
  }
  return true;
}

/** The connected hosts, one connection each, so a request that arrives reaches its host at once. */
export class HookHosts {
  private readonly byKey = new Map<string, HookHost>();

  get open(): number {
    return this.byKey.size;
  }

  admit(host: HookHost) {
    const older = this.byKey.get(host.key);
    this.byKey.set(host.key, host);
    older?.replaced();
  }

  remove(host: HookHost) {
    if (this.byKey.get(host.key) === host) this.byKey.delete(host.key);
  }

  isOnline(key: string): boolean {
    return this.byKey.has(key);
  }

  isCapableOnline(
    key: string,
    scopeId: string,
    required: readonly string[] = [],
  ): boolean {
    const host = this.byKey.get(key);
    return (
      host !== undefined &&
      host.scopeIds.has(scopeId) &&
      satisfiesCapabilities(host, required)
    );
  }

  hasCapableHost(
    scopeId: string,
    required: readonly string[] = [],
    excludeKey?: string,
  ): boolean {
    for (const host of this.byKey.values()) {
      if (excludeKey !== undefined && host.key === excludeKey) continue;
      if (host.scopeIds.has(scopeId) && satisfiesCapabilities(host, required))
        return true;
    }
    return false;
  }

  hasOnlineHostInScope(scopeId: string): boolean {
    for (const host of this.byKey.values()) {
      if (host.scopeIds.has(scopeId)) return true;
    }
    return false;
  }

  /** Sends a notification message to every online host subscribed to `scopeId`. */
  notifyScope(scopeId: string, message: HookServerMessage): number {
    let sent = 0;
    for (const host of this.byKey.values()) {
      if (host.scopeIds.has(scopeId)) {
        host.notify(message);
        sent++;
      }
    }
    return sent;
  }

  capableHostsForScope(
    scopeId: string,
    required: readonly string[] = [],
    preferredHostKey?: string | null,
    excludeKey?: string,
  ): HookHost[] {
    const matched: HookHost[] = [];
    for (const host of this.byKey.values()) {
      if (excludeKey !== undefined && host.key === excludeKey) continue;
      if (host.scopeIds.has(scopeId) && satisfiesCapabilities(host, required))
        matched.push(host);
    }
    matched.sort((a, b) => {
      if (preferredHostKey) {
        if (a.key === preferredHostKey && b.key !== preferredHostKey) return -1;
        if (b.key === preferredHostKey && a.key !== preferredHostKey) return 1;
      }
      if (a.priority !== b.priority) return b.priority - a.priority;
      return a.key.localeCompare(b.key);
    });
    return matched;
  }

  wake(key: string) {
    this.byKey.get(key)?.wake();
  }

  /**
   * Wakes capable hosts in `scopeId`. When the preferred home host is online and capable,
   * wakes it first so it gets first claim without unnecessary contention.
   */
  wakeScope(
    scopeId: string,
    preferredHostKey?: string | null,
    required: readonly string[] = [],
    excludeKey?: string,
  ) {
    if (
      preferredHostKey &&
      preferredHostKey !== excludeKey &&
      this.isCapableOnline(preferredHostKey, scopeId, required)
    ) {
      this.byKey.get(preferredHostKey)?.wake();
      return;
    }
    for (const host of this.capableHostsForScope(
      scopeId,
      required,
      preferredHostKey,
      excludeKey,
    )) {
      host.wake();
    }
  }

  checkIdle(key: string) {
    this.byKey.get(key)?.checkIdle();
  }

  /** The connections of `userId`'s hosts, or of every host when it is undefined. */
  of(userId?: string): HookHost[] {
    return [...this.byKey.values()].filter(
      (host) => userId === undefined || host.userId === userId,
    );
  }
}
