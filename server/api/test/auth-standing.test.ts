import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";

import { freezeAccount, markDeleted } from "../src/account/deletion.ts";
import {
  appHostOf,
  attachStandingCache,
  checkStanding,
  StandingCache,
} from "../src/auth.ts";
import type { Database } from "../src/db.ts";
import { bodySha256, requestMessage } from "../src/devices/signature.ts";
import { standingDevices } from "../src/devices/standing.ts";
import { RelayAccess } from "../src/relay/access.ts";
import {
  caller,
  emptyTables,
  hostAuthorization,
  migratedDatabase,
  registered,
  signInMac,
  signText,
  type TestDevice,
} from "./accounts.ts";
import { body, testApp } from "./support.ts";
import { sessionToken } from "./tokens.ts";

let database: Database;
let drop: () => Promise<void>;

beforeAll(async () => {
  ({ database, drop } = await migratedDatabase());
});

beforeEach(async () => {
  await emptyTables(database);
});

afterAll(() => drop());

function deviceAuthorization(
  device: TestDevice,
  method: string,
  path: string,
  content = "",
): string {
  const sha = bodySha256(new TextEncoder().encode(content));
  const time = String(Math.floor(Date.now() / 1000));
  const message = requestMessage("device", method, path, time, sha);
  return `SikemuxDevice ${device.key}.${time}.${signText(device, message)}`;
}

describe("frozen account enforcement on signed host/device HTTP requests", () => {
  it("rejects signed SikemuxHost and SikemuxDevice requests immediately when frozen", async () => {
    const app = testApp(database);
    const mac = await registered(app, "user_a", "host");
    const iphone = await registered(app, "user_a", "client");

    const beforeHost = await app.request("/v1/devices", {
      headers: { authorization: hostAuthorization(mac, "GET", "/v1/devices") },
    });
    expect(beforeHost.status).toBe(200);

    const beforeDevice = await app.request("/v1/ask-inbox", {
      headers: {
        authorization: deviceAuthorization(iphone, "GET", "/v1/ask-inbox"),
      },
    });
    expect(beforeDevice.status).toBe(200);

    const relay = new RelayAccess(database.db);
    expect(await relay.allows(mac.key)).toBe(true);
    expect(await relay.allows(iphone.key)).toBe(true);

    await freezeAccount(database.db, "user_a", { actor: "system" });
    relay.changed("user_a");

    const standing = await standingDevices(database.db)
      .select("devices.key")
      .where("devices.user_id", "=", "user_a")
      .execute();
    expect(standing).toEqual([]);
    expect(await relay.allows(mac.key)).toBe(false);
    expect(await relay.allows(iphone.key)).toBe(false);

    const afterHost = await app.request("/v1/devices", {
      headers: { authorization: hostAuthorization(mac, "GET", "/v1/devices") },
    });
    expect(afterHost.status).toBe(403);
    expect((await body(afterHost, "ApiError")).error.message).toContain(
      "locked for its safety",
    );

    const afterDevice = await app.request("/v1/ask-inbox", {
      headers: {
        authorization: deviceAuthorization(iphone, "GET", "/v1/ask-inbox"),
      },
    });
    expect(afterDevice.status).toBe(403);
    expect((await body(afterDevice, "ApiError")).error.message).toContain(
      "locked for its safety",
    );
  });

  it("evicts attached StandingCache synchronously on freezeAccount without LISTEN", async () => {
    const cache = new StandingCache();
    attachStandingCache(database.db, cache);

    await checkStanding(database.db, {
      userId: "user_cached",
      via: "session",
      sessionId: "sess_cached",
    });

    await freezeAccount(database.db, "user_cached", { actor: "system" });

    await expect(
      checkStanding(database.db, {
        userId: "user_cached",
        via: "session",
        sessionId: "sess_cached",
      }),
    ).rejects.toThrow(/locked for its safety/);
  });
});

describe("dynamic appOrigin host in API error messages", () => {
  it("extracts host from configured appOrigin and falls back to app.sikemux.com", () => {
    expect(appHostOf(undefined)).toBe("app.sikemux.com");
    expect(appHostOf("")).toBe("app.sikemux.com");
    expect(appHostOf("not-a-url")).toBe("app.sikemux.com");
    expect(appHostOf("javascript://evil.example/path")).toBe("app.sikemux.com");
    expect(appHostOf("ftp://files.acme.example")).toBe("app.sikemux.com");
    expect(appHostOf("file:///etc/passwd")).toBe("app.sikemux.com");
    expect(appHostOf("http://localhost:5173")).toBe("localhost:5173");
    expect(appHostOf("https://sikemux.acme.example")).toBe(
      "sikemux.acme.example",
    );
    expect(appHostOf("https://app.acme.example:8443")).toBe(
      "app.acme.example:8443",
    );
  });

  it("uses configured appOrigin host in accountDeleted, admit, and removed-host errors", async () => {
    const customOrigin = "https://sikemux.acme.example";
    const app = testApp(database, undefined, { appOrigin: customOrigin });
    const mac = await registered(app, "user_a", "host");

    // 1. admit(): host trying a session-only route (DELETE /v1/devices/:key/push)
    const pushPath = `/v1/devices/${mac.key}/push`;
    const hostDenied = await app.request(pushPath, {
      method: "DELETE",
      headers: { authorization: hostAuthorization(mac, "DELETE", pushPath) },
    });
    expect(hostDenied.status).toBe(403);
    const deniedErr = await body(hostDenied, "ApiError");
    expect(deniedErr.error.message).toContain("sikemux.acme.example");
    expect(deniedErr.error.message).not.toContain("app.sikemux.com");

    // 2. registerDevice(): removed host attempting Mac browser sign-in
    const removeRes = await caller(app)(
      `/v1/devices/${mac.key}`,
      await sessionToken("user_a"),
      { method: "DELETE" },
    );
    expect(removeRes.status).toBe(204);

    const readd = await signInMac(app, "user_a", { device: mac });
    expect(readd.response.status).toBe(403);
    const readdErr = await body(readd.response, "ApiError");
    expect(readdErr.error.message).toContain("sikemux.acme.example/host");
    expect(readdErr.error.message).not.toContain("app.sikemux.com");

    // 3. accountDeleted(): deleted account hitting a normal route
    await markDeleted(database.db, {
      userId: "user_a",
      actor: "user:user_a",
      via: "test",
      deletedInClerk: false,
    });
    const deletedRes = await caller(app)(
      "/v1/devices",
      await sessionToken("user_a"),
    );
    expect(deletedRes.status).toBe(401);
    const deletedErr = await body(deletedRes, "ApiError");
    expect(deletedErr.error.message).toContain("sikemux.acme.example");
    expect(deletedErr.error.message).not.toContain("app.sikemux.com");
  });
});
