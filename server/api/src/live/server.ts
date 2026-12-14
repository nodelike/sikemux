import type { Server } from "node:http";

import type { Verifier } from "../auth.ts";
import { teamActive } from "../billing/team.ts";
import type { Database } from "../db.ts";
import type { RateLimiter } from "../limits.ts";
import type { Logger } from "../log.ts";
import type { Pusher } from "../push/send.ts";
import { routeSockets } from "../sockets/upgrades.ts";
import { Hub, type Presence } from "./hub.ts";
import {
  listenForEvents,
  type AccountWatcher,
  type Listener,
} from "./listener.ts";
import { LIVE_OPTIONS, type LiveOptions } from "./options.ts";
import { LastSeenBatcher, LIVE_SOCKET, LiveSocket } from "./socket.ts";

interface LiveServices {
  database: Database;
  databaseUrl: string;
  verifier: Verifier;
  limiter: RateLimiter;
  trustedProxyHops?: number;
  log: Logger;
  appOrigin: string;
  pusher: Pusher;
  /** Told of the hub, for the routes that say which devices are online. */
  presence: Presence;
  /** Told of every account change the hub hears of. */
  watchers?: AccountWatcher[];
  options?: Partial<LiveOptions>;
}

export interface Live {
  hub: Hub;
  /** Flushes buffered devices.last_seen_at writes immediately. */
  flush(): Promise<void>;
  /** Stops taking connections, says bye to every open one and waits for their cursors. */
  stop(): Promise<void>;
}

export const LIVE_PATH = "/v1/live";

/** Serves /v1/live on the API's own HTTP server, with one raw WebSocket per device. */
export function attachLive(server: Server, services: LiveServices): Live {
  const options = { ...LIVE_OPTIONS, ...services.options };
  const { database, limiter, log, appOrigin } = services;
  let stopping = false;
  const broadcasts = new Set<Promise<void>>();
  const hub = new Hub(options, (userId) => {
    if (stopping) return;
    const task = broadcastHostPresence(database.db, hub, userId, () => stopping)
      .catch((error: unknown) =>
        log.warn({ err: error }, "broadcasting host presence failed"),
      )
      .finally(() => {
        broadcasts.delete(task);
      });
    broadcasts.add(task);
  });
  const lastSeen = new LastSeenBatcher(
    database.db,
    log,
    options.lastSeenFlushMs,
  );
  services.presence.attach(hub);
  const context = {
    db: database.db,
    verifier: services.verifier,
    hub,
    limiter,
    trustedProxyHops: services.trustedProxyHops,
    log,
    options,
    pusher: services.pusher,
    lastSeen,
  };
  const sockets = routeSockets(server, {
    path: LIVE_PATH,
    kind: LIVE_SOCKET,
    origins: [appOrigin],
    options,
    maxPayloadBytes: options.maxPayloadBytes,
    limiter,
    trustedProxyHops: services.trustedProxyHops,
    log,
    open: () => hub.open,
    accept: (ws, ip) => new LiveSocket(ws, ip, context).start(),
  });

  const watchers = services.watchers ?? [];
  let listener: Listener | undefined = listenForEvents(
    services.databaseUrl,
    log,
    (userId) => {
      hub.wake(userId);
      for (const watcher of watchers) watcher.changed(userId);
    },
    () => {
      hub.wakeAll();
      for (const watcher of watchers) watcher.missed();
    },
  );
  const sweep = setInterval(() => {
    hub
      .sweep(database.db, log)
      .catch((error: unknown) =>
        log.warn({ err: error }, "sweeping live connections failed"),
      );
  }, options.sweepMs);

  return {
    hub,
    flush() {
      return lastSeen.flush();
    },
    async stop() {
      if (stopping) return;
      stopping = true;
      sockets.stop();
      clearInterval(sweep);
      await hub.closeAll(options.reconnectSpreadMs);
      await Promise.allSettled(broadcasts);
      await lastSeen.stop();
      await listener?.close();
      listener = undefined;
    },
  };
}

async function broadcastHostPresence(
  db: Database["db"],
  hub: Hub,
  userId: string,
  isStopping: () => boolean,
) {
  const peers = await db
    .selectFrom("org_users as self")
    .innerJoin("orgs", "orgs.id", "self.org_id")
    .innerJoin("org_users as peer", (join) =>
      join
        .onRef("peer.org_id", "=", "self.org_id")
        .onRef("peer.user_id", "!=", "self.user_id"),
    )
    .select([
      "self.org_id as org",
      "self.id as member",
      "peer.user_id as peerUserId",
    ])
    .where("self.user_id", "=", userId)
    .where(teamActive)
    .execute();
  if (isStopping() || peers.length === 0) return;
  const online = hub.hasHost(userId);
  for (const { org, member, peerUserId } of peers) {
    hub.notifyHostPresence(peerUserId, {
      type: "presence",
      org,
      member,
      online,
    });
  }
}
