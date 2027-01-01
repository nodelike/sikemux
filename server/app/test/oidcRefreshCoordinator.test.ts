import assert from "node:assert/strict";
import { describe, it } from "node:test";

import type { StorageLike } from "../src/auth/oidcPayload.ts";
import {
  OidcRefreshCoordinator,
  type BroadcastChannelLike,
  type LockManagerLike,
  type OidcRefreshOutcome,
  type StorageEventLike,
} from "../src/auth/oidcRefreshCoordinator.ts";

class FakeLockManager implements LockManagerLike {
  private queues = new Map<string, Promise<unknown>>();

  request<T>(
    name: string,
    _options: { mode: "exclusive" },
    callback: () => Promise<T>,
  ): Promise<T> {
    const prior = this.queues.get(name) ?? Promise.resolve();
    const run = prior.then(() => callback());
    const tail = run.then(
      () => undefined,
      () => undefined,
    );
    this.queues.set(name, tail);
    return run;
  }
}

class FakeChannelHub {
  private channels = new Map<string, Set<BroadcastChannelLike>>();
  private delayMs: number;

  constructor(delayMs = 0) {
    this.delayMs = delayMs;
  }

  create = (name: string): BroadcastChannelLike => {
    let peers = this.channels.get(name);
    if (!peers) {
      peers = new Set();
      this.channels.set(name, peers);
    }
    const channel: BroadcastChannelLike = {
      onmessage: null,
      postMessage: (message: unknown) => {
        const snapshot = structuredClone(message);
        for (const peer of [...(this.channels.get(name) ?? [])]) {
          if (peer === channel) continue;
          const deliver = () => peer.onmessage?.({ data: snapshot });
          if (this.delayMs > 0) setTimeout(deliver, this.delayMs);
          else queueMicrotask(deliver);
        }
      },
      close: () => {
        this.channels.get(name)?.delete(channel);
      },
    };
    peers.add(channel);
    return channel;
  };
}

class FakeSharedStorage {
  readonly data = new Map<string, string>();
  private listeners = new Map<string, Set<(event: StorageEventLike) => void>>();

  forTab(tabId: string): {
    storage: StorageLike;
    subscribe: (listener: (event: StorageEventLike) => void) => () => void;
  } {
    const emit = (key: string, newValue: string | null) => {
      for (const [otherId, set] of this.listeners) {
        if (otherId === tabId) continue;
        for (const listener of [...set]) {
          queueMicrotask(() => listener({ key, newValue }));
        }
      }
    };
    return {
      storage: {
        getItem: (key) => this.data.get(key) ?? null,
        setItem: (key, value) => {
          this.data.set(key, value);
          emit(key, value);
        },
        removeItem: (key) => {
          this.data.delete(key);
          emit(key, null);
        },
      },
      subscribe: (listener) => {
        let set = this.listeners.get(tabId);
        if (!set) {
          set = new Set();
          this.listeners.set(tabId, set);
        }
        set.add(listener);
        return () => set.delete(listener);
      },
    };
  }
}

interface FakePayload {
  accessToken: string;
  expiresAtMs: number;
  userId: string;
}

function parseFakePayload(raw: unknown) {
  if (typeof raw !== "object" || raw === null) return null;
  const obj = raw as Partial<FakePayload>;
  if (
    typeof obj.accessToken !== "string" ||
    typeof obj.expiresAtMs !== "number"
  ) {
    return null;
  }
  return { accessToken: obj.accessToken, expiresAtMs: obj.expiresAtMs };
}

function makeTab({
  tabId,
  now,
  locks,
  hub,
  sharedStorage,
  fetchRefresh,
  useChannel = true,
}: {
  tabId: string;
  now: () => number;
  locks: LockManagerLike | null;
  hub: FakeChannelHub;
  sharedStorage: FakeSharedStorage;
  fetchRefresh: () => Promise<OidcRefreshOutcome>;
  useChannel?: boolean;
}) {
  let token: { token: string; expiresAtMs: number } | null = null;
  const adopted: FakePayload[] = [];
  let signedOutCount = 0;
  const { storage, subscribe } = sharedStorage.forTab(tabId);

  const coordinator = new OidcRefreshCoordinator({
    scopeKey: "https://api.acme.example/v1/auth/oidc/refresh",
    tabId,
    now,
    refreshSkewMs: 60_000,
    adoptWaitMs: 120,
    fallbackLockTtlMs: 2_000,
    fallbackPollMs: 15,
    fallbackClaimDelayMs: 5,
    getCurrentToken: () => token,
    parsePayload: parseFakePayload,
    fetchRefresh,
    onAdoptPayload: (raw) => {
      const parsed = raw as FakePayload;
      token = { token: parsed.accessToken, expiresAtMs: parsed.expiresAtMs };
      adopted.push(parsed);
    },
    onSignedOut: () => {
      token = null;
      signedOutCount += 1;
    },
    locks,
    createChannel: useChannel ? hub.create : () => null,
    storage,
    subscribeStorage: subscribe,
  });

  return {
    coordinator,
    getToken: () => token,
    adopted,
    getSignedOutCount: () => signedOutCount,
  };
}

describe("OidcRefreshCoordinator", () => {
  it("serializes simultaneous cross-tab wakeups via navigator.locks and adopts via BroadcastChannel without storing tokens in localStorage", async () => {
    const now = () => 1_700_000_000_000;
    const locks = new FakeLockManager();
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let refreshCalls = 0;
    const fetchRefresh = async (): Promise<OidcRefreshOutcome> => {
      refreshCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 25));
      const payload: FakePayload = {
        accessToken: `jwt-fresh-${refreshCalls}`,
        expiresAtMs: now() + 15 * 60_000,
        userId: "user_ada",
      };
      return {
        kind: "ok",
        rawPayload: payload,
        accessToken: payload.accessToken,
        expiresAtMs: payload.expiresAtMs,
      };
    };

    const tabA = makeTab({
      tabId: "tab-a",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh,
    });
    const tabB = makeTab({
      tabId: "tab-b",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh,
    });

    const [tokenA, tokenB] = await Promise.all([
      tabA.coordinator.refresh(),
      tabB.coordinator.refresh(),
    ]);

    assert.equal(refreshCalls, 1);
    assert.equal(tokenA, "jwt-fresh-1");
    assert.equal(tokenB, "jwt-fresh-1");
    assert.equal(tabA.getToken()?.token, "jwt-fresh-1");
    assert.equal(tabB.getToken()?.token, "jwt-fresh-1");

    // Verify no access JWT ever touches localStorage.
    for (const value of sharedStorage.data.values()) {
      assert.equal(value.includes("jwt-fresh"), false);
      assert.equal(value.includes("user_ada"), false);
    }

    tabA.coordinator.close();
    tabB.coordinator.close();
  });

  it("recovers cleanly via request-token when BroadcastChannel lags behind lock handoff", async () => {
    const now = () => 1_700_000_000_000;
    const locks = new FakeLockManager();
    const hub = new FakeChannelHub(20);
    const sharedStorage = new FakeSharedStorage();

    let refreshCalls = 0;
    const fetchRefresh = async (): Promise<OidcRefreshOutcome> => {
      refreshCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 10));
      const payload: FakePayload = {
        accessToken: `jwt-lag-${refreshCalls}`,
        expiresAtMs: now() + 15 * 60_000,
        userId: "user_ada",
      };
      return {
        kind: "ok",
        rawPayload: payload,
        accessToken: payload.accessToken,
        expiresAtMs: payload.expiresAtMs,
      };
    };

    const tabA = makeTab({
      tabId: "tab-a",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh,
    });
    const tabB = makeTab({
      tabId: "tab-b",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh,
    });

    const [tokenA, tokenB] = await Promise.all([
      tabA.coordinator.refresh(),
      tabB.coordinator.refresh(),
    ]);

    assert.equal(refreshCalls, 1);
    assert.equal(tokenA, "jwt-lag-1");
    assert.equal(tokenB, "jwt-lag-1");

    tabA.coordinator.close();
    tabB.coordinator.close();
  });

  it("falls back to storage lease locking when navigator.locks is unavailable", async () => {
    const now = () => 1_700_000_000_000;
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let refreshCalls = 0;
    const fetchRefresh = async (): Promise<OidcRefreshOutcome> => {
      refreshCalls += 1;
      await new Promise((resolve) => setTimeout(resolve, 35));
      const payload: FakePayload = {
        accessToken: `jwt-fallback-${refreshCalls}`,
        expiresAtMs: now() + 15 * 60_000,
        userId: "user_ada",
      };
      return {
        kind: "ok",
        rawPayload: payload,
        accessToken: payload.accessToken,
        expiresAtMs: payload.expiresAtMs,
      };
    };

    const tabA = makeTab({
      tabId: "tab-a",
      now,
      locks: null,
      hub,
      sharedStorage,
      fetchRefresh,
    });
    const tabB = makeTab({
      tabId: "tab-b",
      now,
      locks: null,
      hub,
      sharedStorage,
      fetchRefresh,
    });

    const pA = tabA.coordinator.refresh();
    await new Promise((resolve) => setTimeout(resolve, 10));
    const pB = tabB.coordinator.refresh();
    const [tokenA, tokenB] = await Promise.all([pA, pB]);

    assert.equal(refreshCalls, 1);
    assert.equal(tokenA, "jwt-fallback-1");
    assert.equal(tokenB, "jwt-fallback-1");

    tabA.coordinator.close();
    tabB.coordinator.close();
  });

  it("propagates 401 unauthorized and explicit sign-out across tabs via BroadcastChannel and storage fallback", async () => {
    let clock = 1_700_000_000_000;
    const now = () => clock;
    const locks = new FakeLockManager();
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let refreshCalls = 0;
    const tabA = makeTab({
      tabId: "tab-a",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        refreshCalls += 1;
        await new Promise((resolve) => setTimeout(resolve, 15));
        return { kind: "unauthorized" };
      },
    });
    const tabB = makeTab({
      tabId: "tab-b",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        refreshCalls += 1;
        return { kind: "unauthorized" };
      },
    });
    const tabCStorageOnly = makeTab({
      tabId: "tab-c",
      now,
      locks,
      hub,
      sharedStorage,
      useChannel: false,
      fetchRefresh: async () => ({ kind: "unauthorized" }),
    });

    const [resA, resB] = await Promise.all([
      tabA.coordinator.refresh(),
      tabB.coordinator.refresh(),
    ]);
    await new Promise((resolve) => setTimeout(resolve, 10));

    assert.equal(refreshCalls, 1);
    assert.equal(resA, null);
    assert.equal(resB, null);
    assert.ok(tabA.getSignedOutCount() >= 1);
    assert.ok(tabB.getSignedOutCount() >= 1);
    assert.ok(tabCStorageOnly.getSignedOutCount() >= 1);

    // publishSession shares callback-exchanged sessions with sibling tabs.
    clock += 5_000;
    const callbackPayload: FakePayload = {
      accessToken: "jwt-callback",
      expiresAtMs: now() + 15 * 60_000,
      userId: "user_ada",
    };
    tabA.coordinator.publishSession(
      callbackPayload,
      callbackPayload.expiresAtMs,
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(tabB.getToken()?.token, "jwt-callback");

    // broadcastSignOut clears sibling tabs immediately.
    clock += 1_000;
    tabA.coordinator.broadcastSignOut();
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(tabB.getToken(), null);

    tabA.coordinator.close();
    tabB.coordinator.close();
    tabCStorageOnly.coordinator.close();
  });

  it("does not invoke fetchRefresh when closed while waiting on the storage fallback lock", async () => {
    const now = () => 1_700_000_000_000;
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let releaseHolder!: () => void;
    const holderDone = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    let waiterCalls = 0;

    const holder = makeTab({
      tabId: "tab-holder",
      now,
      locks: null,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        await holderDone;
        return { kind: "error" };
      },
    });
    const waiter = makeTab({
      tabId: "tab-waiter",
      now,
      locks: null,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        waiterCalls += 1;
        return { kind: "error" };
      },
    });

    const pHolder = holder.coordinator.refresh();
    await new Promise((resolve) => setTimeout(resolve, 15));
    const pWaiter = waiter.coordinator.refresh();
    await new Promise((resolve) => setTimeout(resolve, 15));

    // Close the waiting tab while it is still spinning on the storage lease lock.
    waiter.coordinator.close();
    const waiterResult = await pWaiter;
    assert.equal(waiterResult, null);
    assert.equal(waiterCalls, 0);

    releaseHolder();
    await pHolder;
    holder.coordinator.close();
  });

  it("does not apply payload or broadcast if closed while fetchRefresh is in flight", async () => {
    const now = () => 1_700_000_000_000;
    const locks = new FakeLockManager();
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let resolveFetch!: (outcome: OidcRefreshOutcome) => void;
    const tabA = makeTab({
      tabId: "tab-a",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh: () =>
        new Promise<OidcRefreshOutcome>((resolve) => {
          resolveFetch = resolve;
        }),
    });
    const tabB = makeTab({
      tabId: "tab-b",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh: async () => ({ kind: "error" }),
    });

    const pA = tabA.coordinator.refresh();
    await new Promise((resolve) => setTimeout(resolve, 10));
    tabA.coordinator.close();
    const payload: FakePayload = {
      accessToken: "jwt-late",
      expiresAtMs: now() + 15 * 60_000,
      userId: "user_ada",
    };
    resolveFetch({
      kind: "ok",
      rawPayload: payload,
      accessToken: payload.accessToken,
      expiresAtMs: payload.expiresAtMs,
    });

    assert.equal(await pA, null);
    assert.equal(tabA.getToken(), null);
    assert.equal(tabB.getToken(), null);
    tabB.coordinator.close();
  });

  it("rethrows an error thrown by fetchRefresh once without falling back and re-running it", async () => {
    const now = () => 1_700_000_000_000;
    const locks = new FakeLockManager();
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();

    let calls = 0;
    const tab = makeTab({
      tabId: "tab-err",
      now,
      locks,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        calls += 1;
        throw new Error("unexpected refresh bug");
      },
    });

    await assert.rejects(
      () => tab.coordinator.refresh(),
      /unexpected refresh bug/,
    );
    assert.equal(calls, 1);
    tab.coordinator.close();
  });

  it("falls back to storage lease lock only when navigator.locks.request itself throws", async () => {
    const now = () => 1_700_000_000_000;
    const hub = new FakeChannelHub(0);
    const sharedStorage = new FakeSharedStorage();
    const brokenLocks: LockManagerLike = {
      async request() {
        throw new Error("SecurityError: Web Locks blocked");
      },
    };

    let calls = 0;
    const tab = makeTab({
      tabId: "tab-sec",
      now,
      locks: brokenLocks,
      hub,
      sharedStorage,
      fetchRefresh: async () => {
        calls += 1;
        const payload: FakePayload = {
          accessToken: "jwt-after-lock-fallback",
          expiresAtMs: now() + 15 * 60_000,
          userId: "user_ada",
        };
        return {
          kind: "ok",
          rawPayload: payload,
          accessToken: payload.accessToken,
          expiresAtMs: payload.expiresAtMs,
        };
      },
    });

    const token = await tab.coordinator.refresh();
    assert.equal(token, "jwt-after-lock-fallback");
    assert.equal(calls, 1);
    tab.coordinator.close();
  });
});
