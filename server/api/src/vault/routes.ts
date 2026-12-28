import type { Services } from "../app.ts";
import { Hono, type Context } from "hono";

import { requireIdentity, type AuthEnv } from "../auth.ts";
import { ApiFailure, badRequest, limitBody, readBody } from "../http.ts";
import { perUser } from "../limits.ts";
import type { StashFiles } from "../stash/files.ts";
import {
  addKeys,
  addUses,
  createVault,
  putEntry,
  putVaultVouches,
  removeEntry,
  rotateVault,
  setVaultPqKey,
} from "./change.ts";
import {
  MAX_PERSONAL_ENTRY_BYTES,
  personalState,
  putPersonalDoc,
  putPersonalEntry,
  readPersonalDoc,
  removePersonalDoc,
  removePersonalEntry,
  setHostMode,
} from "./personal.ts";
import { vaultState, vaultUses } from "./state.ts";

const ENTRY_ID = /^[0-9a-f]{32}$/;
const REVISION = /^[1-9][0-9]{0,8}$/;
const PERSONAL_ID = /^[0-9a-f]{64}$/;
const PERSONAL_REVISION = /^(0|[1-9][0-9]{0,8})$/;

/** The most one sealed value takes in a body, with room for the fields around it. */
const SEALED_BYTES = 87_400 + 256;

function asker(c: Context<AuthEnv>) {
  const { userId, deviceKey } = c.get("identity");
  if (!deviceKey)
    throw new ApiFailure(403, "forbidden", "Only a host holds the vault.");
  return { userId, hostKey: deviceKey };
}

function entryId(c: Context): string {
  const id = c.req.param("id") ?? "";
  if (!ENTRY_ID.test(id))
    throw badRequest("A vault entry's id is 32 lowercase hex characters.");
  return id;
}

function personalId(c: Context): string {
  const id = c.req.param("id") ?? "";
  if (!PERSONAL_ID.test(id))
    throw badRequest(
      "A personal vault item's id is 64 lowercase hex characters.",
    );
  return id;
}

function revisionOf(c: Context, pattern = REVISION): number {
  const revision = c.req.query("revision") ?? "";
  if (!pattern.test(revision))
    throw badRequest("Send the current revision as ?revision=<number>.");
  return Number(revision);
}

/**
 * The account's vault: sign-ins its hosts share, sealed under a key only they hold. The server
 * keeps the sealed entries and the key sealed for each host, and reads neither.
 */
export function vaultRoutes({
  database: { db },
  verifier,
  limiter,
  stash,
  extension,
}: Pick<
  Services,
  "database" | "verifier" | "limiter" | "stash" | "extension"
>) {
  const asHost = requireIdentity(verifier, db, { accept: ["host"] });
  const asUploadingHost = requireIdentity(verifier, db, {
    accept: ["host"],
    streamed: () => true,
  });
  const stored = (): StashFiles => {
    if (!stash || !stash.hasKey)
      throw new ApiFailure(
        503,
        "unavailable",
        "This server keeps no documents for the vault.",
      );
    return stash;
  };
  const onAccount = requireIdentity(verifier, db, {
    accept: ["session", "host", "device"],
  });
  const state = (c: Context<AuthEnv>) => {
    const { userId, hostKey } = asker(c);
    return vaultState(db, userId, hostKey);
  };

  return new Hono<AuthEnv>()
    .get("/", asHost, perUser(limiter, "vault-get", 120), async (c) =>
      c.json(await state(c)),
    )
    .post(
      "/",
      limitBody<AuthEnv>(3 * SEALED_BYTES),
      asHost,
      perUser(limiter, "vault-create", 10),
      async (c) => {
        await createVault(db, asker(c), await readBody(c, "VaultCreate"));
        return c.json(await state(c), 201);
      },
    )
    .put(
      "/pq-key",
      limitBody<AuthEnv>(8 * 1024),
      asHost,
      perUser(limiter, "vault-pq-key", 30),
      async (c) => {
        await setVaultPqKey(
          db,
          asker(c),
          await readBody(c, "VaultPqKeyPut"),
          extension,
        );
        return c.body(null, 204);
      },
    )
    .put(
      "/keys",
      limitBody<AuthEnv>(51 * SEALED_BYTES),
      asHost,
      perUser(limiter, "vault-keys", 30),
      async (c) => {
        await addKeys(db, asker(c), await readBody(c, "VaultKeysAdd"));
        return c.json(await state(c));
      },
    )
    .put(
      "/vouches",
      limitBody<AuthEnv>(16 * (180_000 + 512)),
      asHost,
      perUser(limiter, "vault-vouches", 30),
      async (c) => {
        await putVaultVouches(db, asker(c), await readBody(c, "VaultVouches"));
        return c.body(null, 204);
      },
    )
    .post(
      "/rotate",
      limitBody<AuthEnv>(
        552 * SEALED_BYTES + MAX_PERSONAL_ENTRY_BYTES + 5000 * 256,
      ),
      asHost,
      perUser(limiter, "vault-rotate", 10),
      async (c) => {
        await rotateVault(db, asker(c), await readBody(c, "VaultRotate"));
        return c.json(await state(c));
      },
    )
    .put(
      "/entries/:id",
      limitBody<AuthEnv>(2 * SEALED_BYTES),
      asHost,
      perUser(limiter, "vault-put", 120),
      async (c) => {
        const id = entryId(c);
        const body = await readBody(c, "VaultEntryPut");
        return c.json(await putEntry(db, asker(c), id, body));
      },
    )
    .delete(
      "/entries/:id",
      asHost,
      perUser(limiter, "vault-delete", 120),
      async (c) => {
        const id = entryId(c);
        const revision = c.req.query("revision") ?? "";
        if (!REVISION.test(revision))
          throw badRequest(
            "Send the entry's current revision as ?revision=<number>.",
          );
        await removeEntry(db, asker(c), id, Number(revision));
        return c.body(null, 204);
      },
    )
    .get(
      "/personal",
      asHost,
      perUser(limiter, "vault-personal-get", 120),
      async (c) => c.json(await personalState(db, asker(c), extension)),
    )
    .put(
      "/personal/entries/:id",
      limitBody<AuthEnv>(2 * SEALED_BYTES),
      asHost,
      perUser(limiter, "vault-personal-put", 120),
      async (c) => {
        const id = personalId(c);
        const body = await readBody(c, "VaultPersonalEntryPut");
        return c.json(
          await putPersonalEntry(db, asker(c), id, body, extension),
        );
      },
    )
    .delete(
      "/personal/entries/:id",
      asHost,
      perUser(limiter, "vault-personal-delete", 120),
      async (c) => {
        const id = personalId(c);
        const revision = revisionOf(c);
        await removePersonalEntry(
          db,
          stash,
          asker(c),
          id,
          revision,
          c.get("log"),
        );
        return c.body(null, 204);
      },
    )
    .put(
      "/personal/docs/:id",
      asUploadingHost,
      perUser(limiter, "vault-personal-doc-put", 60),
      async (c) => {
        const id = personalId(c);
        const revision = revisionOf(c, PERSONAL_REVISION);
        return c.json(
          await putPersonalDoc(
            db,
            stored(),
            asker(c),
            id,
            revision,
            {
              declared: Number(c.req.header("content-length") ?? 0),
              body: c.req.raw.body ?? (async function* () {})(),
              checkBody: c.get("checkBody"),
              log: c.get("log"),
            },
            extension,
          ),
        );
      },
    )
    .get(
      "/personal/docs/:id",
      asHost,
      perUser(limiter, "vault-personal-doc-get", 240),
      async (c) => {
        const id = personalId(c);
        const stream = await readPersonalDoc(
          db,
          stored(),
          asker(c),
          id,
          c.get("log"),
          c.req.raw.signal,
        );
        if (!stream) return new Response(null, { status: 499 });
        return c.body(stream, 200, {
          "content-type": "application/octet-stream",
          "cache-control": "private, no-store",
        });
      },
    )
    .delete(
      "/personal/docs/:id",
      asHost,
      perUser(limiter, "vault-personal-doc-delete", 120),
      async (c) => {
        const id = personalId(c);
        const revision = revisionOf(c);
        await removePersonalDoc(
          db,
          stash,
          asker(c),
          id,
          revision,
          c.get("log"),
        );
        return c.body(null, 204);
      },
    )
    .put(
      "/hosts/:key/mode",
      limitBody<AuthEnv>(1024),
      asHost,
      perUser(limiter, "vault-host-mode", 30),
      async (c) => {
        const body = await readBody(c, "VaultHostModePut");
        await setHostMode(db, asker(c), c.req.param("key"), body);
        return c.body(null, 204);
      },
    )
    .post(
      "/uses",
      limitBody<AuthEnv>(256 * 1024),
      asHost,
      perUser(limiter, "vault-uses-add", 60),
      async (c) => {
        await addUses(db, asker(c), await readBody(c, "VaultUsesAdd"));
        return c.body(null, 204);
      },
    )
    .get("/uses", onAccount, perUser(limiter, "vault-uses", 120), async (c) => {
      const entry = c.req.query("entry");
      if (entry !== undefined && !ENTRY_ID.test(entry))
        throw badRequest("A vault entry's id is 32 lowercase hex characters.");
      return c.json(await vaultUses(db, c.get("identity").userId, entry));
    });
}
