import { generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { vaultPqKeyMessage } from "../src/devices/signature.ts";
import { createVault, setVaultPqKey } from "../src/vault/change.ts";
import { vaultState } from "../src/vault/state.ts";
import { emptyTables, migratedDatabase } from "./accounts.ts";

const USER = "user_pqc_vault";

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
  await database.db.insertInto("users").values({ id: USER }).execute();
});

afterAll(async () => {
  await drop();
});

function makeHost() {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const der = publicKey.export({ format: "der", type: "spki" });
  const key = der.subarray(der.length - 32).toString("hex");
  const pqKey = randomBytes(1184).toString("base64url");
  const signature = sign(
    null,
    Buffer.from(vaultPqKeyMessage(key, pqKey), "utf8"),
    privateKey,
  ).toString("base64url");
  return { key, privateKey, pqKey, signature };
}

it("verifies and publishes host ML-KEM-768 keys on account vaults", async () => {
  const host = makeHost();
  const other = makeHost();
  await database.db
    .insertInto("devices")
    .values([
      {
        key: host.key,
        user_id: USER,
        role: "host",
        name: "Mac A",
        platform: "macos",
        channel: "nightly",
      },
      {
        key: other.key,
        user_id: USER,
        role: "host",
        name: "Mac B",
        platform: "macos",
        channel: "nightly",
      },
    ])
    .execute();

  // Reject a forged signature.
  await expect(
    setVaultPqKey(
      database.db,
      { userId: USER, hostKey: host.key },
      { pqKey: host.pqKey, signature: other.signature },
    ),
  ).rejects.toMatchObject({ status: 400 });

  // Publish valid PQ key for host A (host B stays legacy without one).
  await setVaultPqKey(
    database.db,
    { userId: USER, hostKey: host.key },
    { pqKey: host.pqKey, signature: host.signature },
  );

  const v3Wrap = randomBytes(1213).toString("base64url");
  await createVault(
    database.db,
    { userId: USER, hostKey: host.key },
    {
      recoveryKey: "11".repeat(32),
      recoveryWrap: randomBytes(92).toString("base64url"),
      key: v3Wrap,
    },
  );

  const accountVault = await vaultState(database.db, USER, host.key);
  expect(accountVault.vault?.key).toBe(v3Wrap);
  expect(accountVault.vault?.hostPqKeys).toEqual([
    { hostKey: host.key, pqKey: host.pqKey, signature: host.signature },
  ]);
});
