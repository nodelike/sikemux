import { sql } from "kysely";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { openDatabase, type Database } from "../src/db.ts";
import { freshDatabase, log } from "./support.ts";

describe("openDatabase", () => {
  let database: Database;
  let drop: () => Promise<void>;

  beforeAll(async () => {
    const fresh = await freshDatabase();
    drop = fresh.drop;
    database = openDatabase(fresh.url, log);
  });

  afterAll(async () => {
    await database.close();
    await drop();
  });

  it("does not crash when a checked-out connection fails mid-transaction", async () => {
    await expect(
      database.db.transaction().execute(async (trx) => {
        const { rows } = await sql<{ pid: number }>`
          select pg_backend_pid() as pid
        `.execute(trx);
        const pid = rows[0]?.pid;
        expect(pid).toBeTypeOf("number");
        await sql`select pg_terminate_backend(${pid})`.execute(database.db);
        await new Promise((resolve) => setTimeout(resolve, 50));
        await sql`select 1`.execute(trx);
      }),
    ).rejects.toThrow();

    expect(await database.ping(2_000)).toBe(true);
  });
});
