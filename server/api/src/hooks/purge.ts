import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { Logger } from "../log.ts";
import { HOOK_OPTIONS } from "./options.ts";

/** Drops expired webhook deliveries and returns expired fencing leases to the queue. */
export async function purgeHookDeliveries(
  db: Kysely<Tables>,
  log: Logger,
): Promise<void> {
  const dropped = await db
    .deleteFrom("hook_deliveries")
    .where((eb) =>
      eb.or([
        eb("expires_at", "<", sql<Date>`now()`),
        eb.and([
          eb("scope_id", "is", null),
          eb(
            "received_at",
            "<",
            sql<Date>`now() - make_interval(secs => ${HOOK_OPTIONS.keptMs / 1000})`,
          ),
        ]),
      ]),
    )
    .executeTakeFirst();
  if (dropped.numDeletedRows > 0n)
    log.info(
      { requests: Number(dropped.numDeletedRows) },
      "dropped expired webhook deliveries",
    );

  const reclaimed = await db
    .updateTable("hook_deliveries")
    .set({
      status: "queued",
      lease_holder_host_key: null,
      lease_until: null,
    })
    .where("status", "=", "leased")
    .where("lease_until", "<=", sql<Date>`now()`)
    .executeTakeFirst();
  if (reclaimed.numUpdatedRows > 0n)
    log.info(
      { leases: Number(reclaimed.numUpdatedRows) },
      "reclaimed expired webhook delivery leases",
    );
}
