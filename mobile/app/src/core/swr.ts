import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { Directory, File, Paths } from 'expo-file-system';

import { problem as problemOf } from '@/core/problem';
import { writeWhole } from '@/devices/disk';

const MAX_MEMORY_ENTRIES = 160;
const DEFAULT_MAX_DISK_BYTES = 1024 * 1024;
const DISK_DEBOUNCE_MS = 500;

function exceedsFastLimit(data: unknown, maxBytes: number): boolean {
  if (typeof data === 'string') return data.length > maxBytes;
  if (data && typeof data === 'object' && 'html' in data) {
    const html = (data as { html?: unknown }).html;
    if (typeof html === 'string' && html.length > maxBytes) return true;
  }
  return false;
}

function scheduleIdle(run: () => void): () => void {
  const ric = (globalThis as { requestIdleCallback?: (cb: () => void, opts?: { timeout?: number }) => number }).requestIdleCallback;
  const cic = (globalThis as { cancelIdleCallback?: (id: number) => void }).cancelIdleCallback;
  if (typeof ric === 'function') {
    const id = ric(run, { timeout: 1500 });
    return () => cic?.(id);
  }
  const id = setTimeout(run, 0);
  return () => clearTimeout(id);
}

const folder = new Directory(Paths.cache, 'swr');

type Entry<T> = {
  data: T | undefined;
  error: string | undefined;
  updatedAt: number;
  fetching: boolean;
  version: number;
  inFlight?: Promise<T>;
  diskKey?: string;
  hydrated?: boolean;
};

type Snapshot<T> = {
  data: T | undefined;
  error: string | undefined;
  fetching: boolean;
  updatedAt: number;
};

const EMPTY: Snapshot<undefined> = { data: undefined, error: undefined, fetching: false, updatedAt: 0 };

const entries = new Map<string, Entry<unknown>>();
const snapshots = new Map<string, Snapshot<unknown>>();
const listeners = new Map<string, Set<() => void>>();
const pendingDiskWrites = new Map<string, () => void>();

function diskFile(diskKey: string): File {
  let hash = 5381;
  for (let i = 0; i < diskKey.length; i += 1) hash = ((hash * 33) ^ diskKey.charCodeAt(i)) >>> 0;
  return new File(folder, `${hash.toString(16)}-${encodeURIComponent(diskKey.slice(0, 48))}.json`);
}

function scheduleDiskWrite(diskKey: string, data: unknown, maxBytes: number) {
  const existing = pendingDiskWrites.get(diskKey);
  if (existing) {
    existing();
    pendingDiskWrites.delete(diskKey);
  }
  if (exceedsFastLimit(data, maxBytes)) return;
  let cancelIdle: (() => void) | undefined;
  const timer = setTimeout(() => {
    cancelIdle = scheduleIdle(() => {
      pendingDiskWrites.delete(diskKey);
      try {
        const text = JSON.stringify({ v: 1, at: Date.now(), data });
        if (text.length > maxBytes) return;
        folder.create({ idempotent: true, intermediates: true });
        writeWhole(diskFile(diskKey), text);
      } catch {
        // Cache persistence is best-effort; in-memory SWR stays intact.
      }
    });
  }, DISK_DEBOUNCE_MS);
  pendingDiskWrites.set(diskKey, () => {
    clearTimeout(timer);
    cancelIdle?.();
  });
}

function deleteDiskFile(diskKey: string) {
  const pending = pendingDiskWrites.get(diskKey);
  if (pending) {
    pending();
    pendingDiskWrites.delete(diskKey);
  }
  try {
    const file = diskFile(diskKey);
    if (file.exists) file.delete();
  } catch {
    // Ignore best-effort cache cleanup failures.
  }
}

function touch<T>(key: string, entry: Entry<T>) {
  entries.delete(key);
  entries.set(key, entry as Entry<unknown>);
  if (entries.size <= MAX_MEMORY_ENTRIES) return;
  for (const [oldest, candidate] of entries) {
    if (entries.size <= MAX_MEMORY_ENTRIES) break;
    if (listeners.has(oldest) || candidate.fetching) continue;
    entries.delete(oldest);
    snapshots.delete(oldest);
  }
}

function getOrCreate<T>(key: string): Entry<T> {
  let found = entries.get(key) as Entry<T> | undefined;
  if (!found) {
    found = { data: undefined, error: undefined, updatedAt: 0, fetching: false, version: 0 };
    touch(key, found);
  }
  return found;
}

function notify(key: string) {
  const found = entries.get(key);
  if (!found) {
    snapshots.delete(key);
  } else {
    snapshots.set(key, {
      data: found.data,
      error: found.error,
      fetching: found.fetching,
      updatedAt: found.updatedAt,
    });
  }
  listeners.get(key)?.forEach((listener) => listener());
}

function subscribe(key: string, listener: () => void) {
  let set = listeners.get(key);
  if (!set) {
    set = new Set();
    listeners.set(key, set);
  }
  set.add(listener);
  return () => {
    set.delete(listener);
    if (!set.size && listeners.get(key) === set) listeners.delete(key);
  };
}

function snapshotOf<T>(key: string | null): Snapshot<T> {
  if (!key) return EMPTY as Snapshot<T>;
  const kept = snapshots.get(key) as Snapshot<T> | undefined;
  if (kept) return kept;
  const found = entries.get(key) as Entry<T> | undefined;
  if (!found) return EMPTY as Snapshot<T>;
  const snap: Snapshot<T> = {
    data: found.data,
    error: found.error,
    fetching: found.fetching,
    updatedAt: found.updatedAt,
  };
  snapshots.set(key, snap);
  return snap;
}

export function subscribeCache(key: string, listener: () => void): () => void {
  return subscribe(key, listener);
}

export function readCacheSnapshot<T>(key: string | null): Snapshot<T> {
  return snapshotOf<T>(key);
}

export function readCache<T>(key: string): T | undefined {
  return (entries.get(key) as Entry<T> | undefined)?.data;
}

export async function hydrateCache<T>(key: string, diskKey: string, valid?: (value: unknown) => value is T): Promise<T | undefined> {
  const entry = getOrCreate<T>(key);
  entry.diskKey = diskKey;
  if (entry.data !== undefined || entry.hydrated) return entry.data;
  entry.hydrated = true;
  try {
    const file = diskFile(diskKey);
    if (!file.exists) return undefined;
    const raw = JSON.parse(await file.text()) as { v?: number; at?: number; data?: unknown };
    if (raw?.v !== 1 || raw.data === undefined) return undefined;
    if (valid && !valid(raw.data)) return undefined;
    if (entries.get(key) !== entry || entry.data !== undefined) return entry.data;
    entry.data = raw.data as T;
    entry.updatedAt = typeof raw.at === 'number' ? raw.at : 0;
    entry.version += 1;
    touch(key, entry);
    notify(key);
    return entry.data;
  } catch {
    return undefined;
  }
}

export function primeCache<T>(key: string, data: T, opts?: { diskKey?: string; maxBytes?: number }) {
  const entry = getOrCreate<T>(key);
  entry.data = data;
  entry.error = undefined;
  entry.updatedAt = Date.now();
  entry.version += 1;
  if (opts?.diskKey) {
    entry.diskKey = opts.diskKey;
    scheduleDiskWrite(opts.diskKey, data, opts.maxBytes ?? DEFAULT_MAX_DISK_BYTES);
  }
  touch(key, entry);
  notify(key);
}

export function fetchQuery<T>(
  key: string,
  fetcher: () => Promise<T>,
  opts?: {
    staleMs?: number;
    force?: boolean;
    diskKey?: string;
    maxBytes?: number;
  },
): Promise<T> {
  const entry = getOrCreate<T>(key);
  if (opts?.diskKey) entry.diskKey = opts.diskKey;
  const staleMs = opts?.staleMs ?? 15_000;
  const fresh = entry.data !== undefined && (staleMs === Infinity || Date.now() - entry.updatedAt < staleMs);
  if (!opts?.force && fresh) return Promise.resolve(entry.data as T);
  if (entry.inFlight) return entry.inFlight;

  entry.fetching = true;
  touch(key, entry);
  notify(key);

  const run = fetcher()
    .then((data) => {
      if (entries.get(key) !== entry) return data;
      entry.data = data;
      entry.error = undefined;
      entry.updatedAt = Date.now();
      entry.fetching = false;
      entry.inFlight = undefined;
      entry.version += 1;
      if (entry.diskKey) scheduleDiskWrite(entry.diskKey, data, opts?.maxBytes ?? DEFAULT_MAX_DISK_BYTES);
      touch(key, entry);
      notify(key);
      return data;
    })
    .catch((err: unknown) => {
      if (entries.get(key) === entry) {
        entry.error = problemOf(err);
        entry.fetching = false;
        entry.inFlight = undefined;
        notify(key);
      }
      throw err;
    });

  entry.inFlight = run;
  return run;
}

/** Optimistically updates one cached key and returns a rollback that restores it unless a newer fetch superseded it. */
export function patchCache<T>(key: string, updater: (prev: T | undefined) => T | undefined): () => void {
  const existed = entries.has(key);
  const entry = getOrCreate<T>(key);
  const previous = entry.data;
  const next = updater(previous);
  if (next === previous) return () => {};
  const token = (entry.version += 1);
  entry.data = next;
  touch(key, entry);
  if (entry.diskKey && next !== undefined) scheduleDiskWrite(entry.diskKey, next, DEFAULT_MAX_DISK_BYTES);
  notify(key);

  return () => {
    if (entries.get(key) !== entry || entry.version !== token) return;
    if (!existed && previous === undefined) {
      entries.delete(key);
      notify(key);
      return;
    }
    entry.data = previous;
    entry.version += 1;
    if (entry.diskKey && previous !== undefined) scheduleDiskWrite(entry.diskKey, previous, DEFAULT_MAX_DISK_BYTES);
    notify(key);
  };
}

/** Optimistically updates every cached entry whose key begins with `prefix`, returning one combined rollback. */
export function patchMatching<T>(prefix: string, updater: (prev: T) => T): () => void {
  const rollbacks: (() => void)[] = [];
  for (const [key, entry] of entries) {
    if (!key.startsWith(prefix) || entry.data === undefined) continue;
    rollbacks.push(patchCache<T>(key, (prev) => (prev === undefined ? undefined : updater(prev))));
  }
  return () => {
    for (const undo of rollbacks) undo();
  };
}

export function invalidateCache(prefix: string) {
  for (const [key, entry] of entries) {
    if (!key.startsWith(prefix)) continue;
    entry.updatedAt = 0;
  }
}

export function forgetCache(prefix: string) {
  for (const [key, entry] of [...entries]) {
    if (!key.startsWith(prefix)) continue;
    if (entry.diskKey) deleteDiskFile(entry.diskKey);
    entries.delete(key);
    notify(key);
  }
}

export type SwrResult<T> = {
  data: T | undefined;
  error: string | undefined;
  loading: boolean;
  refreshing: boolean;
  revalidate: (force?: boolean) => Promise<void>;
};

export function useSwr<T>(
  key: string | null,
  fetcher: (() => Promise<T>) | null,
  opts?: {
    staleMs?: number;
    diskKey?: string;
    maxBytes?: number;
    enabled?: boolean;
    refetchKey?: number;
    valid?: (value: unknown) => value is T;
  },
): SwrResult<T> {
  const enabled = opts?.enabled ?? true;
  const staleMs = opts?.staleMs ?? 15_000;
  const diskKey = opts?.diskKey;
  const maxBytes = opts?.maxBytes;
  const refetchKey = opts?.refetchKey ?? 0;

  const fetcherRef = useRef(fetcher);
  const validRef = useRef(opts?.valid);
  useEffect(() => {
    fetcherRef.current = fetcher;
    validRef.current = opts?.valid;
  });

  const sub = useCallback((listener: () => void) => (key ? subscribe(key, listener) : () => {}), [key]);
  const get = useCallback(() => snapshotOf<T>(key), [key]);
  const snap = useSyncExternalStore(sub, get);

  const revalidate = useCallback(
    async (force = false) => {
      if (!key || !fetcherRef.current) return;
      try {
        await fetchQuery(key, fetcherRef.current, { staleMs, force, diskKey, maxBytes });
      } catch {
        // Error is captured in the cache entry for the caller to render.
      }
    },
    [key, staleMs, diskKey, maxBytes],
  );

  useEffect(() => {
    if (!key || !diskKey) return;
    void hydrateCache<T>(key, diskKey, validRef.current);
  }, [key, diskKey]);

  const hasFetcher = Boolean(fetcher);
  const lastRefetch = useRef(refetchKey);
  useEffect(() => {
    if (!key || !enabled || !hasFetcher) return;
    const forced = refetchKey !== lastRefetch.current;
    lastRefetch.current = refetchKey;
    void (async () => {
      if (diskKey) await hydrateCache<T>(key, diskKey, validRef.current);
      if (!fetcherRef.current) return;
      try {
        await fetchQuery(key, fetcherRef.current, { staleMs, force: forced, diskKey, maxBytes });
      } catch {
        // Error is surfaced via snap.error.
      }
    })();
  }, [key, enabled, hasFetcher, staleMs, diskKey, maxBytes, refetchKey]);

  return useMemo(
    () => ({
      data: snap.data,
      error: snap.error,
      loading: snap.data === undefined && snap.fetching,
      refreshing: snap.data !== undefined && snap.fetching,
      revalidate,
    }),
    [snap.data, snap.error, snap.fetching, revalidate],
  );
}
