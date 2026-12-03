import { generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { afterAll, beforeAll, beforeEach, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { vaultPqKeyMessage } from "../src/devices/signature.ts";
import {
  addOrgKeys,
  createOrgVault,
  rotateOrgVault,
} from "../src/orgvault/change.ts";
import { orgVaultState } from "../src/orgvault/state.ts";
import { Presence } from "../src/live/hub.ts";
import { createVault, setVaultPqKey } from "../src/vault/change.ts";
import { vaultState } from "../src/vault/state.ts";
import { emptyTables, migratedDatabase } from "./accounts.ts";

const USER = "user_pqc_vault";
const ORG = "00000000-0000-4000-8000-000000000001";
const MEMBER = "00000000-0000-4000-8000-000000000002";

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

it("verifies and publishes host ML-KEM-768 keys on account and org vaults", async () => {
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

  // Verify org vault stores 1618-char v3 wraps, exposes pqKey on OrgVaultHost,
  // and lets a holder self-upgrade its own wrap on PUT /keys.
  await database.db
    .insertInto("orgs")
    .values({ id: ORG, name: "PQC Org", created_by: USER })
    .execute();
  await database.db
    .insertInto("org_users")
    .values({ id: MEMBER, org_id: ORG, user_id: USER, role: "owner" })
    .execute();

  const v2Wrap = randomBytes(124).toString("base64url");
  await database.db
    .transaction()
    .execute((trx) =>
      createOrgVault(
        trx,
        { orgId: ORG, userId: USER, hostKey: host.key },
        { key: v2Wrap, approvedOnly: true },
      ),
    );

  await database.db.transaction().execute((trx) =>
    addOrgKeys(
      trx,
      { orgId: ORG, userId: USER, hostKey: host.key },
      { id: MEMBER, role: "owner", active: true },
      {
        generation: 1,
        keys: [{ hostKey: host.key, wrapped: v3Wrap }],
        approvedOnly: true,
      },
    ),
  );

  const upgraded = await orgVaultState(
    database.db,
    ORG,
    { hostKey: host.key, userId: USER, role: "owner" },
    new Presence(),
    async () => new Map(),
  );
  expect(upgraded.vault?.key).toBe(v3Wrap);
  expect(
    upgraded.vault?.hosts?.find((h) => h.hostKey === host.key),
  ).toMatchObject({
    hostKey: host.key,
    pqKey: host.pqKey,
    pqKeySignature: host.signature,
  });
  expect(
    upgraded.vault?.hosts?.find((h) => h.hostKey === other.key)?.pqKey,
  ).toBeUndefined();

  // Rotation also accepts v3 wraps (>256 chars) cleanly.
  const rotatedWrap = randomBytes(1213).toString("base64url");
  await database.db.transaction().execute((trx) =>
    rotateOrgVault(
      trx,
      { orgId: ORG, userId: USER, hostKey: host.key },
      { id: MEMBER, role: "owner", active: true },
      {
        from: 1,
        keys: [{ hostKey: host.key, wrapped: rotatedWrap }],
        entries: [],
        approvedOnly: true,
      },
    ),
  );
  const rotated = await orgVaultState(
    database.db,
    ORG,
    { hostKey: host.key, userId: USER, role: "owner" },
    new Presence(),
    async () => new Map(),
  );
  expect(rotated.vault?.generation).toBe(2);
  expect(rotated.vault?.key).toBe(rotatedWrap);
});
