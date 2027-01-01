import {
  accountEventTypeValues,
  type AccountEvent,
  type LiveRole,
} from "@sikemux/protocol";
import type { ExpressionBuilder, Kysely, SqlBool, Expression } from "kysely";

import type { Tables } from "../db.ts";

const STASH_EVENTS = accountEventTypeValues.filter((type) =>
  type.startsWith("stash."),
);

/**
 * Which of an account's events a connection may read. Hosts learn of phones only when one is
 * revoked; phones never learn of other phones; the web app sees the whole account. Everyone hears
 * of the stash, and hosts of the vault, of the plan, orgs and shares changing, of other hosts' mod
 * changes and of other hosts renamed.
 */
function visibleTo(role: LiveRole, ownKey: string | null) {
  return (eb: ExpressionBuilder<Tables, "events">): Expression<SqlBool> => {
    if (role === "web") return eb.lit(true);
    const own = ownKey === null ? eb.lit(false) : eb("subject", "=", ownKey);
    const accountDeleted = eb("type", "=", "account.deleted");
    const stash = eb("type", "in", STASH_EVENTS);
    const askInbox = eb("type", "=", "ask_inbox.changed");
    const workLedger = eb("type", "=", "work_ledger.changed");
    if (role === "host") {
      const mods = eb("type", "=", "mods.changed");
      return eb.and([
        eb.or([
          own,
          accountDeleted,
          stash,
          askInbox,
          workLedger,
          eb("type", "in", [
            "vault.changed",
            "plan.changed",
            "orgs.changed",
            "shares.changed",
            "catalog.changed",
            "federation.changed",
          ]),
          mods,
          eb.and([
            eb("type", "=", "device.revoked"),
            eb("subject_role", "=", "client"),
          ]),
          eb.and([
            eb("type", "=", "device.changed"),
            eb("subject_role", "=", "host"),
          ]),
        ]),
        eb.not(eb.and([mods, own])),
      ]);
    }
    return eb.or([
      own,
      accountDeleted,
      stash,
      askInbox,
      workLedger,
      eb("subject_role", "=", "host"),
    ]);
  };
}

interface BacklogQuery {
  userId: string;
  role: LiveRole;
  key: string | null;
  after: number;
  limit: number;
}

/** The events after `after` that the connection may read, oldest first. */
export async function backlog(
  db: Kysely<Tables>,
  { userId, role, key, after, limit }: BacklogQuery,
): Promise<AccountEvent[]> {
  const rows = await db
    .selectFrom("events")
    .select(["id", "type", "subject", "subject_role", "reason", "meta", "at"])
    .where("user_id", "=", userId)
    .where("id", ">", String(after))
    .where(visibleTo(role, key))
    .orderBy("id")
    .limit(limit)
    .execute();
  return rows.map((row) => {
    const event: AccountEvent = {
      id: Number(row.id),
      type: row.type,
      at: row.at.toISOString(),
    };
    if (row.subject && row.type.startsWith("stash."))
      event.stashId = row.subject;
    else if (row.subject && row.type === "orgs.changed")
      event.foldId = row.subject;
    else if (row.subject && row.type === "ask_inbox.changed") {
      event.askId = row.subject;
      if (row.meta && typeof row.meta === "object") {
        const version = row.meta["askVersion"];
        const status = row.meta["askStatus"];
        if (
          typeof version === "number" &&
          Number.isSafeInteger(version) &&
          version >= 1
        )
          event.askVersion = version;
        if (typeof status === "string") event.askStatus = status;
      }
    } else if (row.subject && row.type === "work_ledger.changed") {
      event.workId = row.subject;
      if (row.meta && typeof row.meta === "object") {
        const scopeId = row.meta["scopeId"];
        const version = row.meta["workVersion"];
        const eventSeq = row.meta["latestEventSeq"];
        const status = row.meta["workStatus"];
        if (typeof scopeId === "string") event.workScopeId = scopeId;
        if (
          typeof version === "number" &&
          Number.isSafeInteger(version) &&
          version >= 1
        )
          event.workVersion = version;
        if (
          typeof eventSeq === "number" &&
          Number.isSafeInteger(eventSeq) &&
          eventSeq >= 0
        )
          event.workEventSeq = eventSeq;
        if (typeof status === "string") event.workStatus = status;
      }
    } else if (row.subject) event.key = row.subject;
    if (row.subject_role) event.role = row.subject_role;
    if (row.reason) event.reason = row.reason;
    return event;
  });
}
