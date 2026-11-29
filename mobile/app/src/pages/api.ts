import { useCallback, useEffect, useSyncExternalStore } from 'react';
import type { ConnectionLike } from '@sikemux/native';

import { callHost } from '@/core/hostCalls';
import {
  fetchQuery,
  forgetCache,
  invalidateCache,
  patchCache,
  patchMatching,
  primeCache,
  readCache,
  useSwr,
  type SwrResult,
} from '@/core/swr';
import type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams } from '@shared/wire.generated';

export type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams };

const PAGES_STALE_MS = 15_000;
const HTML_MAX_DISK_BYTES = 1_500_000;

export function listPages(connection: ConnectionLike, params: PagesParams): Promise<ListedPage[]> {
  return callHost(connection, 'pages', params);
}

export function readPage(connection: ConnectionLike, params: PageParams): Promise<PageHtml> {
  return callHost(connection, 'page', params);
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
      if (item.id !== page.id) return item;
      changed = true;
      return page;
    });
    return changed ? next : list;
  });
  patchCache<CachedHtml>(pageHtmlKey(core, page.id), (prev) => (prev ? { ...prev, page, versions: page.versions } : prev));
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
