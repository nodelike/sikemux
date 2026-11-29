import { useCallback } from 'react';
import type { ConnectionLike } from '@sikemux/native';

import { useSwr } from '@/core/swr';
import type { CoreCalls } from '@shared/wire.generated';

/** A method this phone calls, as `mobile/app/wire.json` names them. */
type HostMethod = keyof CoreCalls;

/** What the host last answered a call with, and why the latest read failed if it did. */
type HostRead<T> = { data?: T; problem?: string };

const connectionIds = new WeakMap<ConnectionLike, number>();
let nextConnectionId = 0;

function connectionId(connection: ConnectionLike): number {
  let id = connectionIds.get(connection);
  if (!id) {
    id = ++nextConnectionId;
    connectionIds.set(connection, id);
  }
  return id;
}

export async function callHost<M extends HostMethod>(
  connection: ConnectionLike,
  method: M,
  params: CoreCalls[M]['params'],
): Promise<CoreCalls[M]['answer']> {
  return JSON.parse(await connection.call(method, JSON.stringify(params))) as CoreCalls[M]['answer'];
}

/** What the host answers `method` with, served immediately from SWR cache and refreshed whenever `seen` changes. */
export function useHostCall<M extends HostMethod>(
  connection: ConnectionLike | undefined,
  method: M,
  params: CoreCalls[M]['params'],
  seen: string,
): HostRead<CoreCalls[M]['answer']> {
  const asked = JSON.stringify(params);
  const key = connection ? `rpc:${connectionId(connection)}:${method}:${asked}:${seen}` : null;
  const fetcher = useCallback(
    () =>
      connection
        ? connection.call(method, asked).then((text: string) => JSON.parse(text) as CoreCalls[M]['answer'])
        : Promise.reject(new Error('Not connected')),
    [connection, method, asked],
  );
  const { data, error } = useSwr<CoreCalls[M]['answer']>(key, connection ? fetcher : null, {
    staleMs: 20_000,
    enabled: Boolean(connection),
  });
  return { data, problem: error };
}
