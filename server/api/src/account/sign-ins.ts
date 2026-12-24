import type { SignInRemoval } from "@sikemux/protocol";
import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";
import type { Logger } from "../log.ts";
import { retryLater } from "../retry.ts";
import { endAuthSession, type SessionRevoker } from "../auth-provider.ts";
import type { ClerkBackend } from "./clerk.ts";

/** Ends at the active auth provider, by their own ids, the sessions the API recorded but could not end yet. */
export async function retryEndedSessions(
  db: Kysely<Tables>,
  sessions: SessionRevoker | ClerkBackend,
  log: Logger,
  limit: number,
): Promise<void> {
  const due = await db
    .selectFrom("ended_sessions")
    .select("session_id")
    .where("ended_at", "is", null)
    .where("clerk_retry_at", "<=", sql<Date>`now()`)
    .orderBy("clerk_retry_at")
    .limit(limit)
    .execute();
  for (const { session_id } of due) {
    await db.transaction().execute(async (trx) => {
      const row = await trx
        .selectFrom("ended_sessions")
        .select(["user_id", "clerk_attempts"])
        .where("session_id", "=", session_id)
        .where("ended_at", "is", null)
        .forUpdate()
        .skipLocked()
        .executeTakeFirst();
      if (!row) return;
      try {
        await endAuthSession(sessions, session_id);
      } catch (error) {
        const attempts = row.clerk_attempts + 1;
        await trx
          .updateTable("ended_sessions")
          .set({
            clerk_attempts: attempts,
            clerk_retry_at: retryLater(
              log,
              { service: "Clerk", what: "end a session the API ended" },
              { error, attempts, userId: row.user_id },
            ),
          })
          .where("session_id", "=", session_id)
          .execute();
        return;
      }
      await trx
        .updateTable("ended_sessions")
        .set({ ended_at: sql<Date>`clock_timestamp()` })
        .where("session_id", "=", session_id)
        .execute();
    });
  }
}

/** What was taken off since the person last asked, marked told. */
export async function takeRemovals(
  db: Kysely<Tables>,
  userId: string,
): Promise<SignInRemoval[]> {
  const rows = await db
    .updateTable("sign_in_removals")
    .set({ told_at: new Date() })
    .where("user_id", "=", userId)
    .where("told_at", "is", null)
    .returning(["domain", "org_name", "provider", "removed_at"])
    .execute();
  return rows
    .sort((a, b) => a.removed_at.getTime() - b.removed_at.getTime())
    .map((row) => ({
      domain: row.domain,
      orgName: row.org_name,
      provider: row.provider,
      removedAt: row.removed_at.toISOString(),
    }));
}
