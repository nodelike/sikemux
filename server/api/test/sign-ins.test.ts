import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import { sweepClerk } from "../src/account/clerk-sweeper.ts";
import type { Database } from "../src/db.ts";
import { emptyTables, migratedDatabase } from "./accounts.ts";
import { FakeClerk } from "./clerk.ts";
import { log } from "./support.ts";

const MAYA = "user_maya";

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.pool.query("truncate host_sign_ins cascade");
});

afterAll(() => drop());

it("revokes pending ended_sessions in Clerk on sweepClerk", async () => {
  const clerk = new FakeClerk();
  await database.db
    .insertInto("users")
    .values({ id: MAYA, admitted_at: new Date() })
    .execute();
  await database.db
    .insertInto("ended_sessions")
    .values({
      session_id: "sess_due",
      user_id: MAYA,
      made_at: new Date(Date.now() - 10_000),
      ended_at: null,
      clerk_retry_at: new Date(Date.now() - 1_000),
    })
    .execute();

  await sweepClerk(database.db, clerk, log);

  expect(clerk.revoked).toEqual(["sess_due"]);
  const row = await database.db
    .selectFrom("ended_sessions")
    .select("ended_at")
    .where("session_id", "=", "sess_due")
    .executeTakeFirstOrThrow();
  expect(row.ended_at).not.toBeNull();
});
