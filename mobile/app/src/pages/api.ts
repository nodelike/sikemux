import { useSyncExternalStore } from 'react';
import type { ConnectionLike } from '@sikemux/native';

import { callHost } from '@/core/hostCalls';
import type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams } from '@shared/wire.generated';

export type { KeepPageParams, ListedPage, PageHtml, PageParams, PageShare, PagesParams, SharePageParams };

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

export function rememberPages(core: string, pages: readonly ListedPage[]) {
  for (const page of pages) cache.set(keyOf(core, page.id), page);
}

export function rememberPage(core: string, page: ListedPage) {
  cache.set(keyOf(core, page.id), page);
}

export function cachedPage(core: string, id: string): ListedPage | undefined {
  return cache.get(keyOf(core, id));
}

export function notifyPagesChanged(core: string) {
  revisions.set(core, (revisions.get(core) ?? 0) + 1);
  listeners.get(core)?.forEach((listener) => listener());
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
