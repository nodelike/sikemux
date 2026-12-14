import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { Logger } from "../log.ts";

const USES_KEPT_DAYS = 30;

/** Drops vault uses older than 30 days or belonging to removed entries. */
export async function purgeVaultUses(
  db: Kysely<Tables>,
  log: Logger,
): Promise<void> {
  const dropped = await db
    .deleteFrom("vault_uses")
    .where((eb) =>
      eb.or([
        eb(
          "last_at",
          "<",
          sql<Date>`now() - make_interval(days => ${USES_KEPT_DAYS})`,
        ),
        eb.not(
          eb.exists(
            eb
              .selectFrom("vault_entries")
              .select(sql.lit(1).as("one"))
              .whereRef("vault_entries.user_id", "=", "vault_uses.user_id")
              .whereRef("vault_entries.id", "=", "vault_uses.entry_id"),
          ),
        ),
      ]),
    )
    .executeTakeFirst();
  if (dropped.numDeletedRows > 0n)
    log.info(
      { uses: Number(dropped.numDeletedRows) },
      "dropped old vault uses",
    );
}
