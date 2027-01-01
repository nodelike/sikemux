import type { AskInboxConflictError } from "@sikemux/protocol/ask-inbox";
import { Hono, type Context } from "hono";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import { limitBody, readBody } from "../http.ts";
import { perUser } from "../limits.ts";
import {
  AskInboxConflictFailure,
  callerOf,
  createOrUpsertAskInboxItem,
  getAskInboxItem,
  listAskInboxItems,
  transitionAskInboxItem,
  upsertAskInboxKeys,
} from "./store.ts";

const ASK_INBOX_BODY_LIMIT = 512 * 1024;

function conflictResponse(c: Context<AuthEnv>, error: AskInboxConflictFailure) {
  const payload: AskInboxConflictError = {
    error: {
      code: "conflict",
      message: error.message,
      requestId: c.get("requestId"),
    },
    conflict: error.conflict,
  };
  return c.json(payload, 409);
}

export function askInboxRoutes(services: Services) {
  const { database, verifier, limiter, extension } = services;
  const app = new Hono<AuthEnv>();

  app.use("*", limitBody<AuthEnv>(ASK_INBOX_BODY_LIMIT));
  app.use(
    "*",
    requireIdentity(verifier, database.db, {
      accept: ["host", "device", "session"],
    }),
  );
  app.use("*", perUser(limiter, "ask-inbox", 300));

  app.post("/", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "AskInboxCreateRequest");
    try {
      const { item, created } = await createOrUpsertAskInboxItem(
        database.db,
        callerOf(identity),
        body,
        extension,
      );
      return c.json(item, created ? 201 : 200);
    } catch (error) {
      if (error instanceof AskInboxConflictFailure) {
        return conflictResponse(c, error);
      }
      throw error;
    }
  });

  app.get("/", async (c) => {
    const identity = c.get("identity");
    const status = c.req.query("status");
    const since = c.req.query("since");
    const cursor = c.req.query("cursor");
    const originHostId = c.req.query("originHostId");
    const orgId = c.req.query("orgId");
    const limit = c.req.query("limit");
    const result = await listAskInboxItems(
      database.db,
      callerOf(identity, c.req.query("deviceId")),
      {
        ...(status !== undefined ? { status } : {}),
        ...(since !== undefined ? { since } : {}),
        ...(cursor !== undefined ? { cursor } : {}),
        ...(originHostId !== undefined ? { originHostId } : {}),
        ...(orgId !== undefined ? { orgId } : {}),
        ...(limit !== undefined ? { limit } : {}),
      },
      extension,
    );
    return c.json(result);
  });

  app.get("/:id", async (c) => {
    const identity = c.get("identity");
    const item = await getAskInboxItem(
      database.db,
      callerOf(identity, c.req.query("deviceId")),
      c.req.param("id"),
      extension,
    );
    return c.json(item);
  });

  app.post("/:id/keys", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "AskInboxKeysUpsertRequest");
    const result = await upsertAskInboxKeys(
      database.db,
      callerOf(identity),
      c.req.param("id"),
      body,
      extension,
    );
    return c.json(result);
  });

  app.patch("/:id", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "AskInboxTransitionRequest");
    try {
      const item = await transitionAskInboxItem(
        database.db,
        callerOf(identity),
        c.req.param("id"),
        body,
        extension,
      );
      return c.json(item);
    } catch (error) {
      if (error instanceof AskInboxConflictFailure) {
        return conflictResponse(c, error);
      }
      throw error;
    }
  });

  return app;
}
