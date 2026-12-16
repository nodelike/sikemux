import type { DeviceRegistration } from "@sikemux/protocol";
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import type { Database } from "../src/db.ts";
import { registrationMessage } from "../src/devices/signature.ts";
import { RateLimiter } from "../src/limits.ts";
import * as harness from "./accounts.ts";
import {
  caller,
  migratedDatabase,
  newDevice,
  type TestDevice,
} from "./accounts.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

let database: Database;
let drop: () => Promise<void>;
let app: ReturnType<typeof testApp>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await harness.emptyTables(database);
  app = testApp(database);
});

afterAll(() => drop());

const call: ReturnType<typeof caller> = (...args) => caller(app)(...args);
const challenge = (token: string) => harness.challenge(app, token);

function registration(
  device: TestDevice,
  userId: string,
  token: string,
  fields: Partial<DeviceRegistration> = {},
) {
  return harness.registration(app, device, userId, token, {
    role: "client",
    platform: "ios",
    name: "iPhone",
    ...fields,
  });
}

describe("registering a device", () => {
  it("adds a Mac to the account it proves its key for", async () => {
    const mac = newDevice();
    const { response } = await harness.signInMac(app, "user_a", {
      device: mac,
    });
    expect(response.status).toBe(201);
    expect(await body(response, "Device")).toMatchObject({
      key: mac.key,
      role: "host",
      name: "Studio Mac",
      platform: "macos",
      channel: "stable",
      lastSeenAt: null,
    });
    const { rows } = await database.pool.query(
      "select action, subject, detail from audit",
    );
    expect(rows).toEqual([
      {
        action: "device.registered",
        subject: mac.key,
        detail: {
          role: "host",
          name: "Studio Mac",
          platform: "macos",
          via: "mac",
        },
      },
    ]);
  });

  it("adds a phone, which has no channel", async () => {
    const token = await sessionToken("user_a");
    const phone = newDevice();
    const json = await registration(phone, "user_a", token);
    const response = await call("/v1/devices", token, { method: "POST", json });
    expect(response.status).toBe(201);
    expect(await body(response, "Device")).not.toHaveProperty("channel");
  });

  it("updates a device registered again, keeping one row and its name", async () => {
    const token = await sessionToken("user_a");
    const phone = newDevice();
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(phone, "user_a", token),
    });
    const again = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(phone, "user_a", token, {
        name: "Renamed iPhone",
      }),
    });
    expect(again.status).toBe(200);
    expect(await body(again, "Device")).toMatchObject({ name: "iPhone" });
    expect(
      (await database.pool.query("select count(*)::int as n from devices"))
        .rows[0].n,
    ).toBe(1);
  });

  it("handles concurrent registrations of the same new device key", async () => {
    const token = await sessionToken("user_a");
    const phone = newDevice();
    const [first, second] = await Promise.all([
      registration(phone, "user_a", token),
      registration(phone, "user_a", token),
    ]);
    const responses = await Promise.all([
      call("/v1/devices", token, { method: "POST", json: first }),
      call("/v1/devices", token, { method: "POST", json: second }),
    ]);
    expect(responses.map((r) => r.status).sort()).toEqual([200, 201]);
    expect(
      (await database.pool.query("select count(*)::int as n from devices"))
        .rows[0].n,
    ).toBe(1);
  });

  it("refuses a key another account registered", async () => {
    const mac = newDevice();
    const first = await sessionToken("user_a");
    await call("/v1/devices", first, {
      method: "POST",
      json: await registration(mac, "user_a", first),
    });
    const second = await sessionToken("user_b");
    const response = await call("/v1/devices", second, {
      method: "POST",
      json: await registration(mac, "user_b", second),
    });
    expect(response.status).toBe(409);
    expect((await body(response, "ApiError")).error.code).toBe("conflict");
  });

  it("refuses a signature made for another account", async () => {
    const token = await sessionToken("user_a");
    const mac = newDevice();
    const nonce = await challenge(token);
    const signature = harness.signText(
      mac,
      registrationMessage(nonce, "user_b", mac.key),
    );
    const response = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(mac, "user_a", token, { nonce, signature }),
    });
    expect(response.status).toBe(403);
  });

  it("refuses a key the request does not hold", async () => {
    const token = await sessionToken("user_a");
    const claimed = newDevice();
    const holder = newDevice();
    const json = await registration(holder, "user_a", token, {});
    const response = await call("/v1/devices", token, {
      method: "POST",
      json: { ...json, key: claimed.key },
    });
    expect(response.status).toBe(403);
  });

  it("uses each challenge once", async () => {
    const token = await sessionToken("user_a");
    const mac = newDevice();
    const json = await registration(mac, "user_a", token);
    expect(
      (await call("/v1/devices", token, { method: "POST", json })).status,
    ).toBe(201);
    const replay = await call("/v1/devices", token, { method: "POST", json });
    expect(replay.status).toBe(400);
    expect((await body(replay, "ApiError")).error.message).toContain(
      "already used",
    );
  });

  it("refuses another account's challenge", async () => {
    const nonce = await challenge(await sessionToken("user_b"));
    const token = await sessionToken("user_a");
    const response = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(newDevice(), "user_a", token, { nonce }),
    });
    expect(response.status).toBe(400);
  });

  it("refuses an expired challenge", async () => {
    const token = await sessionToken("user_a");
    const nonce = await challenge(token);
    await database.pool.query(
      "update challenges set expires_at = now() - interval '1 second'",
    );
    const response = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(newDevice(), "user_a", token, { nonce }),
    });
    expect(response.status).toBe(400);
  });

  it("adds no computer for a browser or phone sign-in", async () => {
    const token = await sessionToken("user_a");
    const host = await registration(newDevice(), "user_a", token, {
      role: "host",
      platform: "macos",
      channel: "stable",
    });
    expect(
      (await call("/v1/devices", token, { method: "POST", json: host })).status,
    ).toBe(403);
    expect(
      (await database.pool.query("select count(*)::int as n from devices"))
        .rows[0].n,
    ).toBe(0);
  });

  it("refuses a channel from clients", async () => {
    const token = await sessionToken("user_a");
    const client = await registration(newDevice(), "user_a", token, {
      platform: "android",
      channel: "stable",
    });
    expect(
      (await call("/v1/devices", token, { method: "POST", json: client }))
        .status,
    ).toBe(400);
  });

  it("checks the body against the protocol", async () => {
    const token = await sessionToken("user_a");
    const response = await call("/v1/devices", token, {
      method: "POST",
      json: { key: "nope" },
    });
    expect(response.status).toBe(400);
    expect((await body(response, "ApiError")).error.message).toContain(
      "DeviceRegistration",
    );
  });

  it("needs a signed-in user", async () => {
    const response = await app.request("/v1/devices", { method: "POST" });
    expect(response.status).toBe(401);
  });
});

describe("listing devices", () => {
  it("shows only your own, newest first, filtered by role", async () => {
    const mine = await sessionToken("user_a");
    const mac = await harness.registered(app, "user_a", "host");
    const phone = newDevice();
    await call("/v1/devices", mine, {
      method: "POST",
      json: await registration(phone, "user_a", mine),
    });
    await harness.registered(app, "user_b", "host");

    const all = await body(
      await call("/v1/devices", await sessionToken("user_a")),
      "DeviceList",
    );
    expect(all.devices.map((device) => device.key)).toEqual([
      phone.key,
      mac.key,
    ]);
    const hosts = await body(
      await call("/v1/devices?role=host", await sessionToken("user_a")),
      "DeviceList",
    );
    expect(hosts.devices.map((device) => device.key)).toEqual([mac.key]);
  });

  it("refuses an unknown role", async () => {
    const response = await call(
      "/v1/devices?role=admin",
      await sessionToken("user_a"),
    );
    expect(response.status).toBe(400);
  });
});

describe("removing a device", () => {
  it("takes one of your devices off the account and records it", async () => {
    const token = await sessionToken("user_a", {
      claims: { sid: "sess_phone" },
    });
    const mac = newDevice();
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(mac, "user_a", token),
    });
    const response = await call(
      `/v1/devices/${mac.key}`,
      await sessionToken("user_a", { claims: { sid: "sess_web" } }),
      { method: "DELETE" },
    );
    expect(response.status).toBe(204);
    const list = await body(
      await call("/v1/devices", await sessionToken("user_a")),
      "DeviceList",
    );
    expect(list.devices).toEqual([]);
    const { rows } = await database.pool.query(
      "select action from audit order by id",
    );
    expect(rows.map((row) => row.action)).toEqual([
      "device.registered",
      "device.removed",
    ]);
  });

  it("cannot remove someone else's device", async () => {
    const theirs = await sessionToken("user_b");
    const mac = newDevice();
    await call("/v1/devices", theirs, {
      method: "POST",
      json: await registration(mac, "user_b", theirs),
    });
    const response = await call(
      `/v1/devices/${mac.key}`,
      await sessionToken("user_a", { claims: { sid: "sess_web" } }),
      { method: "DELETE" },
    );
    expect(response.status).toBe(404);
    const list = await body(
      await call("/v1/devices", await sessionToken("user_b")),
      "DeviceList",
    );
    expect(list.devices).toHaveLength(1);
  });
});

describe("replacing duplicate client devices", () => {
  const installA = "a".repeat(64);
  const installB = "b".repeat(64);

  it("removes retired keys passed in replaces without touching other phones", async () => {
    const token = await sessionToken("user_a");
    const oldXiaomi = newDevice();
    const otherPhone = newDevice();
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(oldXiaomi, "user_a", token, {
        platform: "android",
        name: "Xiaomi 25098PN5AC",
      }),
    });
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(otherPhone, "user_a", token, {
        platform: "android",
        name: "Pixel 9 Pro",
      }),
    });

    const rotatedXiaomi = newDevice();
    const res = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(rotatedXiaomi, "user_a", token, {
        platform: "android",
        name: "Xiaomi 17 Pro",
        replaces: [oldXiaomi.key],
      }),
    });
    expect(res.status).toBe(201);

    const list = await body(await call("/v1/devices", token), "DeviceList");
    expect(list.devices.map((d) => d.key).sort()).toEqual(
      [otherPhone.key, rotatedXiaomi.key].sort(),
    );

    const events = await database.pool.query<{
      type: string;
      subject: string;
      reason: string | null;
    }>("select type, subject, reason from events order by id");
    expect(events.rows).toContainEqual({
      type: "device.revoked",
      subject: oldXiaomi.key,
      reason: "signed_out",
    });

    const removed = await database.pool.query<{
      reason: string;
      clerk_retry_at: Date | null;
    }>("select reason, clerk_retry_at from removed_devices where key = $1", [
      oldXiaomi.key,
    ]);
    expect(removed.rows).toEqual([
      { reason: "signed_out", clerk_retry_at: null },
    ]);
  });

  it("replaces a prior entry with the same installationId after reinstall", async () => {
    const token = await sessionToken("user_a");
    const first = newDevice();
    const secondPhone = newDevice();
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(first, "user_a", token, {
        platform: "android",
        name: "Xiaomi 17 Pro",
        installationId: installA,
      }),
    });
    await call("/v1/devices", token, {
      method: "POST",
      json: await registration(secondPhone, "user_a", token, {
        platform: "android",
        name: "Pixel 9 Pro",
        installationId: installB,
      }),
    });

    const reinstalled = newDevice();
    const res = await call("/v1/devices", token, {
      method: "POST",
      json: await registration(reinstalled, "user_a", token, {
        platform: "android",
        name: "Xiaomi 17 Pro",
        installationId: installA,
      }),
    });
    expect(res.status).toBe(201);

    const list = await body(await call("/v1/devices", token), "DeviceList");
    expect(list.devices.map((d) => d.key).sort()).toEqual(
      [secondPhone.key, reinstalled.key].sort(),
    );
  });

  it("never removes another user's device, another platform, or a host", async () => {
    const tokenA = await sessionToken("user_a");
    const tokenB = await sessionToken("user_b");
    const userBPhone = newDevice();
    const userAIphone = newDevice();
    const userAMac = newDevice();

    await call("/v1/devices", tokenB, {
      method: "POST",
      json: await registration(userBPhone, "user_b", tokenB, {
        platform: "android",
        name: "Other User Phone",
        installationId: installA,
      }),
    });
    await call("/v1/devices", tokenA, {
      method: "POST",
      json: await registration(userAIphone, "user_a", tokenA, {
        platform: "ios",
        name: "iPhone",
        installationId: installA,
      }),
    });
    await harness.signInMac(app, "user_a", { device: userAMac });

    const userAAndroid = newDevice();
    const res = await call("/v1/devices", tokenA, {
      method: "POST",
      json: await registration(userAAndroid, "user_a", tokenA, {
        platform: "android",
        name: "Xiaomi 17 Pro",
        replaces: [userBPhone.key, userAIphone.key, userAMac.key],
        installationId: installA,
      }),
    });
    expect(res.status).toBe(201);

    const listA = await body(await call("/v1/devices", tokenA), "DeviceList");
    expect(listA.devices.map((d) => d.key).sort()).toEqual(
      [userAIphone.key, userAMac.key, userAAndroid.key].sort(),
    );
    const listB = await body(await call("/v1/devices", tokenB), "DeviceList");
    expect(listB.devices.map((d) => d.key)).toEqual([userBPhone.key]);
  });
});

describe("rate limits", () => {
  it("caps challenges per user", async () => {
    app = testApp(database, new RateLimiter());
    const token = await sessionToken("user_a");
    const statuses = [];
    for (let i = 0; i < 31; i++)
      statuses.push(
        (await call("/v1/devices/challenge", token, { method: "POST" })).status,
      );
    expect(statuses.slice(0, 30).every((status) => status === 200)).toBe(true);
    expect(statuses[30]).toBe(429);
    const other = await call(
      "/v1/devices/challenge",
      await sessionToken("user_b"),
      { method: "POST" },
    );
    expect(other.status).toBe(200);
  });
});
