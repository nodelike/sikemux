import { useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import type { ConnectionLike } from '@sikemux/native';

import { callHost } from '@/core/hostCalls';
import {
  fetchQuery,
  forgetCache,
  hydrateCache,
  invalidateCache,
  patchCache,
  patchMatching,
  primeCache,
  readCache,
  readCacheSnapshot,
  subscribeCache,
  useSwr,
  type SwrResult,
} from '@/core/swr';
import type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams } from '@shared/wire.generated';

export type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams };

const PAGES_STALE_MS = 15_000;
const HTML_MAX_DISK_BYTES = 1_000_000;
const PAGE_READ_TIMEOUT_MS = 25_000;

function withTimeout<T>(promise: Promise<T>, ms: number, message: string): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(message)), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

export function listPages(connection: ConnectionLike, params: PagesParams): Promise<ListedPage[]> {
  return callHost(connection, 'pages', params);
}

export function readPage(connection: ConnectionLike, params: PageParams): Promise<PageHtml> {
  return withTimeout(callHost(connection, 'page', params), PAGE_READ_TIMEOUT_MS, 'Timed out loading artifact.');
}

export function keepPage(connection: ConnectionLike, params: KeepPageParams): Promise<null> {
  return callHost(connection, 'keepPage', params);
}

export function sharePage(connection: ConnectionLike, params: SharePageParams): Promise<PageShare> {
  return callHost(connection, 'sharePage', params);
}

export function stopPageShare(connection: ConnectionLike, params: PageParams): Promise<null> {
  return callHost(connection, 'stopPageShare', params);
}

const revisions = new Map<string, number>();
const listeners = new Map<string, Set<() => void>>();
const cache = new Map<string, ListedPage>();

const keyOf = (core: string, id: string) => `${core}\0${id}`;
const listPrefix = (core: string) => `pages:${core}\0`;
const htmlPrefix = (core: string) => `pageHtml:${core}\0`;

export function pagesListKey(core: string, project?: string, words = ''): string {
  return `${listPrefix(core)}${project ?? ''}\0${words}`;
}

export function pageHtmlKey(core: string, id: string): string {
  return `${htmlPrefix(core)}${id}`;
}

function isPageList(value: unknown): value is ListedPage[] {
  return Array.isArray(value);
}

type CachedHtml = { html: string; versions?: number; page?: ListedPage };

function isCachedHtml(value: unknown): value is CachedHtml {
  return Boolean(value && typeof value === 'object' && typeof (value as Partial<CachedHtml>).html === 'string');
}

export function rememberPages(core: string, pages: readonly ListedPage[]) {
  for (const page of pages) cache.set(keyOf(core, page.id), page);
}

export function rememberPage(core: string, page: ListedPage) {
  cache.set(keyOf(core, page.id), page);
}

export function cachedPage(core: string, id: string): ListedPage | undefined {
  return cache.get(keyOf(core, id));
}

export function cachedPagesList(core: string, project?: string, words = ''): ListedPage[] | undefined {
  return readCache<ListedPage[]>(pagesListKey(core, project, words));
}

export function notifyPagesChanged(core: string) {
  invalidateCache(listPrefix(core));
  revisions.set(core, (revisions.get(core) ?? 0) + 1);
  listeners.get(core)?.forEach((listener) => listener());
}

export function forgetPagesForHost(core: string) {
  forgetCache(listPrefix(core));
  forgetCache(htmlPrefix(core));
  const prefix = `${core}\0`;
  for (const key of [...cache.keys()]) {
    if (key.startsWith(prefix)) cache.delete(key);
  }
}

export function prefetchPages(core: string, connection: ConnectionLike) {
  const key = pagesListKey(core);
  const diskKey = `pages:${core}:all`;
  void fetchQuery(
    key,
    async () => {
      const listed = await listPages(connection, {});
      rememberPages(core, listed);
      return listed;
    },
    { staleMs: PAGES_STALE_MS, diskKey },
  ).catch(() => {});
}

export function usePagesList(
  core: string,
  connection: ConnectionLike | undefined,
  opts: { project?: string; words?: string; enabled: boolean; refreshSignal?: number },
): SwrResult<ListedPage[]> {
  const project = opts.project;
  const words = opts.words ?? '';
  const key = pagesListKey(core, project, words);
  const diskKey = words ? undefined : `pages:${core}:${project ?? 'all'}`;
  const fetcher = useCallback(async () => {
    if (!connection) throw new Error('Not connected');
    const params: PagesParams = {
      ...(project ? { project } : {}),
      ...(words ? { words } : {}),
    };
    const listed = await listPages(connection, params);
    rememberPages(core, listed);
    return listed;
  }, [connection, core, project, words]);

  const result = useSwr<ListedPage[]>(key, connection ? fetcher : null, {
    staleMs: PAGES_STALE_MS,
    diskKey,
    enabled: opts.enabled && Boolean(connection),
    refetchKey: opts.refreshSignal,
    valid: isPageList,
  });

  useEffect(() => {
    if (result.data) rememberPages(core, result.data);
  }, [core, result.data]);

  return result;
}

export function useArtifactHtml(
  core: string,
  id: string,
  connection: ConnectionLike | undefined,
  opts: { expectedVersions?: number; reloadTick?: number } = {},
): SwrResult<CachedHtml> {
  const key = pageHtmlKey(core, id);
  const diskKey = `page-html:${core}:${id}`;
  const cached = readCache<CachedHtml>(key);
  const versionMatch =
    cached !== undefined &&
    (opts.expectedVersions === undefined || cached.versions === undefined || cached.versions === opts.expectedVersions);

  const fetcher = useCallback(async () => {
    if (!connection) throw new Error('Not connected');
    const result = await readPage(connection, { id, standalone: true, skipPicture: true });
    if (result.page) rememberPage(core, result.page);
    return {
      html: result.html ?? '',
      versions: result.page?.versions,
      page: result.page ?? undefined,
    };
  }, [connection, core, id]);

  return useSwr<CachedHtml>(key, connection ? fetcher : null, {
    staleMs: versionMatch ? Infinity : 0,
    diskKey,
    maxBytes: HTML_MAX_DISK_BYTES,
    enabled: Boolean(connection),
    refetchKey: opts.reloadTick,
    valid: isCachedHtml,
  });
}

function patchPageEverywhere(core: string, id: string, update: (page: ListedPage) => ListedPage): () => void {
  const previousMeta = cache.get(keyOf(core, id));
  if (previousMeta) cache.set(keyOf(core, id), update(previousMeta));

  const undoLists = patchMatching<ListedPage[]>(listPrefix(core), (list) => {
    let changed = false;
    const next = list.map((item) => {
      if (item.id !== id) return item;
      changed = true;
      return update(item);
    });
    return changed ? next : list;
  });

  const undoHtml = patchCache<CachedHtml>(pageHtmlKey(core, id), (prev) => (prev?.page ? { ...prev, page: update(prev.page) } : prev));

  return () => {
    if (previousMeta) cache.set(keyOf(core, id), previousMeta);
    else cache.delete(keyOf(core, id));
    undoLists();
    undoHtml();
  };
}

export function recordPageUpdate(core: string, page: ListedPage) {
  rememberPage(core, page);
  patchMatching<ListedPage[]>(listPrefix(core), (list) => {
    let changed = false;
    const next = list.map((item) => {
      if (item.id !== page.id || item === page) return item;
      changed = true;
      return page;
    });
    return changed ? next : list;
  });
  patchCache<CachedHtml>(pageHtmlKey(core, page.id), (prev) => {
    if (!prev || (prev.page === page && prev.versions === page.versions)) return prev;
    return { ...prev, page, versions: page.versions };
  });
}

export async function optimisticKeepPage(core: string, connection: ConnectionLike, id: string, keep: boolean): Promise<void> {
  const rollback = patchPageEverywhere(core, id, (page) => (keep ? { ...page, life: 'kept', at: undefined } : { ...page, life: 'goes' }));
  try {
    await keepPage(connection, { id, keep });
    notifyPagesChanged(core);
  } catch (error) {
    rollback();
    throw error;
  }
}

export async function optimisticStopPageShare(core: string, connection: ConnectionLike, id: string): Promise<void> {
  const rollback = patchPageEverywhere(core, id, (page) => ({ ...page, shared: undefined }));
  try {
    await stopPageShare(connection, { id });
    notifyPagesChanged(core);
  } catch (error) {
    rollback();
    throw error;
  }
}

export function recordPageShare(core: string, id: string, nextShare: PageShare | undefined) {
  patchPageEverywhere(core, id, (page) => ({
    ...page,
    life: nextShare ? 'kept' : page.life,
    shared: nextShare,
  }));
  notifyPagesChanged(core);
}

export function primePagesList(core: string, listed: ListedPage[], project?: string) {
  rememberPages(core, listed);
  primeCache(pagesListKey(core, project), listed, { diskKey: `pages:${core}:${project ?? 'all'}` });
}

export function useMultiHostPagesList(
  hosts: readonly { core: string; connection?: ConnectionLike }[],
  opts: { words?: string; enabled: boolean; refreshSignal?: number },
): {
  byCore: Readonly<Record<string, ListedPage[] | undefined>>;
  loading: boolean;
  revalidate: (force?: boolean) => Promise<void>;
} {
  const words = opts.words ?? '';
  const enabled = opts.enabled;
  const refreshSignal = opts.refreshSignal ?? 0;

  const coresKey = hosts.map((host) => host.core).join('\0');
  const connectedKey = hosts
    .filter((host) => Boolean(host.connection))
    .map((host) => host.core)
    .join('\0');
  const stableCores = useMemo(() => (coresKey ? coresKey.split('\0') : []), [coresKey]);

  const hostsRef = useRef(hosts);
  useEffect(() => {
    hostsRef.current = hosts;
  });

  const subscribe = useCallback(
    (listener: () => void) => {
      if (!stableCores.length) return () => {};
      const unsubs = stableCores.map((core) => subscribeCache(pagesListKey(core, undefined, words), listener));
      return () => unsubs.forEach((off) => off());
    },
    [stableCores, words],
  );

  const snapCache = useRef<{ byCore: Record<string, ListedPage[] | undefined>; anyFetching: boolean; anyData: boolean }>({
    byCore: {},
    anyFetching: false,
    anyData: false,
  });

  const getSnapshot = useCallback(() => {
    const prev = snapCache.current;
    let same = Object.keys(prev.byCore).length === stableCores.length;
    let anyFetching = false;
    let anyData = false;
    const nextByCore: Record<string, ListedPage[] | undefined> = {};
    for (const core of stableCores) {
      const entry = readCacheSnapshot<ListedPage[]>(pagesListKey(core, undefined, words));
      nextByCore[core] = entry.data;
      if (entry.fetching) anyFetching = true;
      if (entry.data !== undefined) anyData = true;
      if (same && prev.byCore[core] !== entry.data) same = false;
    }
    if (same && prev.anyFetching === anyFetching && prev.anyData === anyData) return prev;
    const next = { byCore: nextByCore, anyFetching, anyData };
    snapCache.current = next;
    return next;
  }, [stableCores, words]);

  const snap = useSyncExternalStore(subscribe, getSnapshot);

  const revalidate = useCallback(
    async (force = false) => {
      await Promise.allSettled(
        hostsRef.current.map(async ({ core, connection }) => {
          const key = pagesListKey(core, undefined, words);
          const diskKey = words ? undefined : `pages:${core}:all`;
          if (diskKey) await hydrateCache<ListedPage[]>(key, diskKey, isPageList);
          if (!connection) return;
          await fetchQuery(
            key,
            async () => {
              const listed = await listPages(connection, words ? { words } : {});
              rememberPages(core, listed);
              return listed;
            },
            { staleMs: PAGES_STALE_MS, force, diskKey },
          );
        }),
      );
    },
    [words],
  );

  useEffect(() => {
    if (words || !stableCores.length) return;
    for (const core of stableCores) {
      void hydrateCache<ListedPage[]>(pagesListKey(core, undefined, ''), `pages:${core}:all`, isPageList);
    }
  }, [stableCores, words]);

  const lastRefresh = useRef(refreshSignal);
  useEffect(() => {
    if (!enabled) return;
    const forced = refreshSignal !== lastRefresh.current;
    lastRefresh.current = refreshSignal;
    void revalidate(forced);
  }, [enabled, connectedKey, words, refreshSignal, revalidate]);

  useEffect(() => {
    for (const core of stableCores) {
      const list = snap.byCore[core];
      if (list) rememberPages(core, list);
    }
  }, [stableCores, snap.byCore]);

  return useMemo(
    () => ({
      byCore: snap.byCore,
      loading: !snap.anyData && snap.anyFetching,
      revalidate,
    }),
    [snap.byCore, snap.anyData, snap.anyFetching, revalidate],
  );
}

export function usePagesRevision(core: string): number {
  return useSyncExternalStore(
    (listener) => {
      let set = listeners.get(core);
      if (!set) {
        set = new Set();
        listeners.set(core, set);
      }
      set.add(listener);
      return () => {
        set.delete(listener);
        if (!set.size && listeners.get(core) === set) listeners.delete(core);
      };
    },
    () => revisions.get(core) ?? 0,
  );
}
