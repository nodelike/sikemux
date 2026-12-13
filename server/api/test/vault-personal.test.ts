import { randomBytes } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { removeDevice } from "../src/devices/removal.ts";
import { StashFiles } from "../src/stash/files.ts";
import { createVault, rotateVault } from "../src/vault/change.ts";
import {
  personalState,
  putPersonalDoc,
  putPersonalEntry,
  setHostMode,
} from "../src/vault/personal.ts";
import { vaultState } from "../src/vault/state.ts";
import { emptyTables, migratedDatabase } from "./accounts.ts";
import { log } from "./support.ts";

const USER = "user_personal_vault";
const HOST = "a".repeat(64);
const OTHER = "b".repeat(64);
const ITEM = "c".repeat(64);
const asker = { userId: USER, hostKey: HOST };
const wrapped = () => randomBytes(92).toString("base64url");

let database: Database;
let drop: () => Promise<void>;
let dir: string;
let store: StashFiles;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
  dir = mkdtempSync(join(tmpdir(), "sikemux-vault-personal-"));
  store = new StashFiles({ dir, key: randomBytes(32) });
});

beforeEach(async () => {
  await emptyTables(database);
  await database.db.insertInto("users").values({ id: USER }).execute();
  await database.db
    .insertInto("devices")
    .values(
      [HOST, OTHER].map((key, index) => ({
        key,
        user_id: USER,
        role: "host" as const,
        name: `Mac ${index}`,
        platform: "macos",
        channel: "nightly",
      })),
    )
    .execute();
  await createVault(database.db, asker, {
    recoveryKey: "11".repeat(32),
    recoveryWrap: wrapped(),
    key: wrapped(),
  });
});

afterAll(async () => {
  await drop();
  rmSync(dir, { recursive: true, force: true });
});

function upload(bytes: Uint8Array) {
  return {
    declared: bytes.byteLength,
    body: (async function* () {
      yield bytes;
    })(),
    checkBody: () => {},
    log,
  };
}

it("refuses an item or document written at a stale revision", async () => {
  const sealed = randomBytes(64).toString("base64url");
  await putPersonalEntry(database.db, asker, ITEM, {
    generation: 1,
    sealed,
    revision: 0,
  });
  await expect(
    putPersonalEntry(database.db, asker, ITEM, {
      generation: 1,
      sealed,
      revision: 0,
    }),
  ).rejects.toMatchObject({ status: 409 });

  const doc = await putPersonalDoc(
    database.db,
    store,
    asker,
    ITEM,
    0,
    upload(randomBytes(512)),
  );
  expect(doc).toMatchObject({ size: 512, revision: 1 });
  await expect(
    putPersonalDoc(database.db, store, asker, ITEM, 0, upload(randomBytes(8))),
  ).rejects.toMatchObject({ status: 409 });
});

it("refuses a host that does not hold the vault key", async () => {
  const outsider = { userId: USER, hostKey: OTHER };
  await expect(personalState(database.db, outsider)).rejects.toMatchObject({
    status: 403,
  });
  await expect(
    putPersonalEntry(database.db, outsider, ITEM, {
      generation: 1,
      sealed: "AAAA",
      revision: 0,
    }),
  ).rejects.toMatchObject({ status: 403 });
});

it("refuses a document past a Free account's quota", async () => {
  const chunk = randomBytes(30 * 1024 * 1024);
  for (const fill of ["d", "e", "f"])
    await putPersonalDoc(
      database.db,
      store,
      asker,
      fill.repeat(64),
      0,
      upload(chunk),
    );
  await expect(
    putPersonalDoc(database.db, store, asker, ITEM, 0, upload(chunk)),
  ).rejects.toMatchObject({ status: 413 });
  const state = await personalState(database.db, asker);
  expect(state).toMatchObject({ quota: 104857600, used: 3 * chunk.length });
});

it("refuses a rotation that leaves out a personal item", async () => {
  await putPersonalEntry(database.db, asker, ITEM, {
    generation: 1,
    sealed: "AAAA",
    revision: 0,
  });
  const rotation = {
    from: 1,
    recoveryWrap: wrapped(),
    keys: [{ hostKey: HOST, wrapped: wrapped() }],
    entries: [],
  };
  await expect(rotateVault(database.db, asker, rotation)).rejects.toMatchObject(
    { status: 409 },
  );

  await rotateVault(database.db, asker, {
    ...rotation,
    personal: [{ id: ITEM, sealed: "BBBB", revision: 1 }],
  });
  const { entries } = await personalState(database.db, asker);
  expect(entries).toMatchObject([
    { id: ITEM, generation: 2, sealed: "BBBB", revision: 2 },
  ]);
});

it("shows a host its mode, and drops the mode but keeps its uses when the host goes", async () => {
  await setHostMode(database.db, asker, OTHER, { mode: "full" });
  await setHostMode(database.db, asker, HOST, { mode: "on_demand" });
  await expect(
    setHostMode(database.db, asker, "f".repeat(64), { mode: "full" }),
  ).rejects.toMatchObject({ status: 400 });
  expect((await vaultState(database.db, USER, OTHER)).vault?.mode).toBe("full");
  expect((await personalState(database.db, asker)).modes).toEqual([
    { hostKey: HOST, mode: "on_demand" },
    { hostKey: OTHER, mode: "full" },
  ]);

  await database.db
    .insertInto("vault_uses")
    .values({
      user_id: USER,
      entry_id: "9".repeat(32),
      plugin: "sikemux.vercel",
      host_key: OTHER,
      actor: "Sikemux",
      count: 1,
      first_at: new Date().toISOString(),
      last_at: new Date().toISOString(),
    })
    .execute();
  await database.db.transaction().execute((trx) =>
    removeDevice(trx, {
      userId: USER,
      key: OTHER,
      reason: "removed",
      actor: `device:${HOST}`,
    }),
  );

  expect((await personalState(database.db, asker)).modes).toEqual([
    { hostKey: HOST, mode: "on_demand" },
  ]);
  const uses = await database.db
    .selectFrom("vault_uses")
    .select("host_key")
    .execute();
  expect(uses).toEqual([{ host_key: OTHER }]);
});
