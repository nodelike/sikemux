import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { addUses, removeEntry } from "../src/vault/change.ts";
import { purgeVaultUses } from "../src/vault/purge.ts";
import { vaultUses } from "../src/vault/state.ts";
import { emptyTables, migratedDatabase } from "./accounts.ts";
import { log } from "./support.ts";

const USER = "user_signins";
const ENTRY = "a".repeat(32);
const HOST = "b".repeat(64);
const OTHER_HOST = "c".repeat(64);

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

async function seedEntry(id: string, plugin = "sikemux.vercel") {
  await database.db
    .insertInto("vault_entries")
    .values({
      id,
      user_id: USER,
      plugin,
      generation: 1,
      sealed: "c2VhbGVk",
      revision: 1,
      updated_by: HOST,
    })
    .execute();
}

beforeEach(async () => {
  await emptyTables(database);
  await database.db.insertInto("users").values({ id: USER }).execute();
  await database.db
    .insertInto("vaults")
    .values({
      user_id: USER,
      recovery_key: "1".repeat(64),
      recovery_wrap: "d3JhcA",
      created_by: HOST,
    })
    .execute();
  await database.db
    .insertInto("devices")
    .values([
      {
        key: HOST,
        user_id: USER,
        role: "host",
        name: "MacBook Pro",
        platform: "macos",
      },
      {
        key: OTHER_HOST,
        user_id: USER,
        role: "host",
        name: "Mac Studio",
        platform: "macos",
      },
    ])
    .execute();
  await seedEntry(ENTRY);
});

afterAll(async () => {
  await drop();
});

const NOW = Date.now();

function minutesAgo(minutes: number): string {
  return new Date(NOW - minutes * 60_000).toISOString();
}

function daysAgo(days: number): string {
  return new Date(NOW - days * 86_400_000).toISOString();
}

it("accepts hosts-only reports and keeps one latest row per entry and host", async () => {
  const send = (hostKey: string, minutes: number) =>
    addUses(
      database.db,
      { userId: USER, hostKey },
      {
        uses: [
          {
            entryId: ENTRY,
            plugin: "sikemux.vercel",
            lastAt: minutesAgo(minutes),
          },
        ],
      },
    );

  await send(HOST, 10);
  await send(HOST, 2);
  await send(HOST, 5);
  await send(OTHER_HOST, 4);

  const { uses } = await vaultUses(database.db, USER);

  expect(uses).toEqual([
    {
      entryId: ENTRY,
      plugin: "sikemux.vercel",
      hostKey: HOST,
      hostName: "MacBook Pro",
      actor: "",
      count: 1,
      firstAt: minutesAgo(2),
      lastAt: minutesAgo(2),
    },
    {
      entryId: ENTRY,
      plugin: "sikemux.vercel",
      hostKey: OTHER_HOST,
      hostName: "Mac Studio",
      actor: "",
      count: 1,
      firstAt: minutesAgo(4),
      lastAt: minutesAgo(4),
    },
  ]);
});

it("ignores legacy actor, count, and firstAt fields from older hosts", async () => {
  await addUses(
    database.db,
    { userId: USER, hostKey: HOST },
    {
      uses: [
        {
          entryId: ENTRY,
          plugin: "sikemux.vercel",
          actor: "Sikemux",
          count: 7,
          firstAt: minutesAgo(20),
          lastAt: minutesAgo(5),
        },
        {
          entryId: ENTRY,
          plugin: "sikemux.vercel",
          actor: "@Otter",
          count: 42,
          firstAt: minutesAgo(15),
          lastAt: minutesAgo(1),
        },
      ],
    },
  );

  const rows = await database.db
    .selectFrom("vault_uses")
    .select(["actor", "count", "first_at", "last_at"])
    .execute();

  expect(rows).toEqual([
    {
      actor: "host",
      count: 1,
      first_at: new Date(minutesAgo(1)),
      last_at: new Date(minutesAgo(1)),
    },
  ]);

  const { uses } = await vaultUses(database.db, USER);
  expect(uses).toHaveLength(1);
  expect(uses[0]).toMatchObject({
    entryId: ENTRY,
    hostKey: HOST,
    actor: "",
    count: 1,
    firstAt: minutesAgo(1),
    lastAt: minutesAgo(1),
  });
});

it("removes uses when an entry is deleted and ignores ghost reports", async () => {
  await addUses(
    database.db,
    { userId: USER, hostKey: HOST },
    {
      uses: [
        {
          entryId: ENTRY,
          plugin: "sikemux.vercel",
          lastAt: minutesAgo(2),
        },
      ],
    },
  );
  await removeEntry(database.db, { userId: USER, hostKey: HOST }, ENTRY, 1);

  const storedAfterDelete = await database.db
    .selectFrom("vault_uses")
    .select("id")
    .execute();
  expect(storedAfterDelete).toEqual([]);

  // Offline host still reports a use for the deleted entry; server must ignore it.
  await addUses(
    database.db,
    { userId: USER, hostKey: OTHER_HOST },
    {
      uses: [
        {
          entryId: ENTRY,
          plugin: "sikemux.vercel",
          lastAt: minutesAgo(1),
        },
      ],
    },
  );
  expect(
    await database.db.selectFrom("vault_uses").select("id").execute(),
  ).toEqual([]);
  expect((await vaultUses(database.db, USER)).uses).toEqual([]);
});

it("returns more than 500 host use rows without truncating", async () => {
  const entryIds = Array.from({ length: 26 }, (_, i) =>
    (i + 1).toString(16).padStart(32, "0"),
  );
  const hostKeys = Array.from({ length: 20 }, (_, i) =>
    (i + 1).toString(16).padStart(64, "0"),
  );
  await database.db
    .insertInto("vault_entries")
    .values(
      entryIds.map((id) => ({
        id,
        user_id: USER,
        plugin: "sikemux.github",
        generation: 1,
        sealed: "c2VhbGVk",
        revision: 1,
        updated_by: HOST,
      })),
    )
    .execute();
  await database.db
    .insertInto("vault_uses")
    .values(
      entryIds.flatMap((entry_id) =>
        hostKeys.map((host_key) => ({
          user_id: USER,
          entry_id,
          plugin: "sikemux.github",
          host_key,
          actor: "host",
          count: 1,
          first_at: minutesAgo(5),
          last_at: minutesAgo(5),
        })),
      ),
    )
    .execute();

  const { uses } = await vaultUses(database.db, USER);

  expect(uses).toHaveLength(520);
});

it("purges uses older than 30 days and ghost rows for missing entries", async () => {
  const staleEntry = "d".repeat(32);
  const ghostEntry = "e".repeat(32);
  await seedEntry(staleEntry, "sikemux.github");

  await database.db
    .insertInto("vault_uses")
    .values([
      {
        user_id: USER,
        entry_id: ENTRY,
        plugin: "sikemux.vercel",
        host_key: HOST,
        actor: "host",
        count: 1,
        first_at: daysAgo(29),
        last_at: daysAgo(29),
      },
      {
        user_id: USER,
        entry_id: staleEntry,
        plugin: "sikemux.github",
        host_key: HOST,
        actor: "host",
        count: 1,
        first_at: daysAgo(31),
        last_at: daysAgo(31),
      },
      {
        user_id: USER,
        entry_id: ghostEntry,
        plugin: "sikemux.github",
        host_key: HOST,
        actor: "host",
        count: 1,
        first_at: minutesAgo(5),
        last_at: minutesAgo(5),
      },
    ])
    .execute();

  await purgeVaultUses(database.db, log);

  const remaining = await database.db
    .selectFrom("vault_uses")
    .select("entry_id")
    .execute();
  expect(remaining).toEqual([{ entry_id: ENTRY }]);
});
