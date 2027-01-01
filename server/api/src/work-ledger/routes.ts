import type { WorkLedgerConflictError } from "@sikemux/protocol/work-ledger";
import { Hono, type Context } from "hono";

import type { Services } from "../app.ts";
import { requireIdentity, type AuthEnv } from "../auth.ts";
import { limitBody, readBody } from "../http.ts";
import { perUser } from "../limits.ts";
import {
  WorkLedgerConflictFailure,
  appendWorkEvent,
  callerOf,
  createWorkItem,
  formatWorkItemEtag,
  getWorkItem,
  listWorkEvents,
  listWorkItems,
  updateWorkItem,
} from "./store.ts";

const WORK_LEDGER_BODY_LIMIT = 512 * 1024;

function conflictResponse(
  c: Context<AuthEnv>,
  error: WorkLedgerConflictFailure,
) {
  const payload: WorkLedgerConflictError = {
    error: {
      code: "conflict",
      message: error.message,
      requestId: c.get("requestId"),
    },
    conflict: error.conflict,
  };
  c.header("ETag", formatWorkItemEtag(error.conflict.item));
  return c.json(payload, 409);
}

export function workLedgerRoutes(services: Services) {
  const { database, verifier, limiter, extension } = services;
  const app = new Hono<AuthEnv>();

  app.use("*", limitBody<AuthEnv>(WORK_LEDGER_BODY_LIMIT));
  app.use(
    "*",
    requireIdentity(verifier, database.db, {
      accept: ["host", "device", "session"],
    }),
  );
  app.use("*", perUser(limiter, "work-ledger", 600));

  app.post("/items", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "WorkLedgerItemCreateRequest");
    try {
      const { item } = await createWorkItem(
        database.db,
        callerOf(identity),
        body,
        extension,
      );
      c.header("ETag", formatWorkItemEtag(item));
      return c.json(item, 201);
    } catch (error) {
      if (error instanceof WorkLedgerConflictFailure) {
        return conflictResponse(c, error);
      }
      throw error;
    }
  });

  app.get("/scopes/:scopeId/items", async (c) => {
    const identity = c.get("identity");
    const status = c.req.query("status");
    const ownerUserId = c.req.query("ownerUserId");
    const requesterUserId = c.req.query("requesterUserId");
    const since = c.req.query("since");
    const cursor = c.req.query("cursor");
    const limit = c.req.query("limit");
    const result = await listWorkItems(
      database.db,
      callerOf(identity),
      c.req.param("scopeId"),
      {
        ...(status !== undefined ? { status } : {}),
        ...(ownerUserId !== undefined ? { ownerUserId } : {}),
        ...(requesterUserId !== undefined ? { requesterUserId } : {}),
        ...(since !== undefined ? { since } : {}),
        ...(cursor !== undefined ? { cursor } : {}),
        ...(limit !== undefined ? { limit } : {}),
      },
      extension,
    );
    return c.json(result);
  });

  app.get("/items/:workId", async (c) => {
    const identity = c.get("identity");
    const item = await getWorkItem(
      database.db,
      callerOf(identity),
      c.req.param("workId"),
      extension,
    );
    c.header("ETag", formatWorkItemEtag(item));
    return c.json(item);
  });

  app.patch("/items/:workId", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "WorkLedgerItemUpdateRequest");
    try {
      const item = await updateWorkItem(
        database.db,
        callerOf(identity),
        c.req.param("workId"),
        body,
        c.req.header("if-match"),
        extension,
      );
      c.header("ETag", formatWorkItemEtag(item));
      return c.json(item);
    } catch (error) {
      if (error instanceof WorkLedgerConflictFailure) {
        return conflictResponse(c, error);
      }
      throw error;
    }
  });

  app.post("/items/:workId/events", async (c) => {
    const identity = c.get("identity");
    const body = await readBody(c, "WorkLedgerEventAppendRequest");
    try {
      const result = await appendWorkEvent(
        database.db,
        callerOf(identity),
        c.req.param("workId"),
        body,
        c.req.header("if-match"),
        extension,
      );
      c.header("ETag", formatWorkItemEtag(result.item));
      return c.json(result, result.deduplicated ? 200 : 201);
    } catch (error) {
      if (error instanceof WorkLedgerConflictFailure) {
        return conflictResponse(c, error);
      }
      throw error;
    }
  });

  app.get("/items/:workId/events", async (c) => {
    const identity = c.get("identity");
    const afterSeq = c.req.query("afterSeq");
    const limit = c.req.query("limit");
    const result = await listWorkEvents(
      database.db,
      callerOf(identity),
      c.req.param("workId"),
      {
        ...(afterSeq !== undefined ? { afterSeq } : {}),
        ...(limit !== undefined ? { limit } : {}),
      },
      extension,
    );
    return c.json(result);
  });

  return app;
}
