import {
  validator,
  type ApiError,
  type Definitions,
  type ErrorCode,
  type ErrorDetail,
} from "@sikemux/protocol";
import type { Context, MiddlewareHandler } from "hono";
import { bodyLimit } from "hono/body-limit";
import type { ContentfulStatusCode } from "hono/utils/http-status";

import type { SignatureReplayStore } from "./auth.ts";
import type { ServerExtension } from "./extension.ts";
import type { Logger } from "./log.ts";

export interface Env {
  Variables: {
    requestId: string;
    log: Logger;
    trustedProxyHops: number;
    appOrigin?: string;
    replayStore?: SignatureReplayStore;
    extension?: ServerExtension;
  };
}

/** What an error says beyond its code and message, such as how recently to verify again. */
type ErrorExtras = Omit<ErrorDetail, "code" | "message" | "requestId">;

/** Thrown by a handler to answer with an error the caller can act on. */
export class ApiFailure extends Error {
  readonly status: ContentfulStatusCode;
  readonly code: ErrorCode;
  readonly extras: ErrorExtras;
  /** Sent as retry-after, when the caller should wait before asking again. */
  readonly retryAfterSeconds: number | undefined;

  constructor(
    status: ContentfulStatusCode,
    code: ErrorCode,
    message: string,
    extras: ErrorExtras = {},
    retryAfterSeconds?: number,
  ) {
    super(message);
    this.status = status;
    this.code = code;
    this.extras = extras;
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

/** The body of every error the API answers, HTTP or a refused WebSocket upgrade. */
export function errorBody(
  requestId: string,
  code: ErrorCode,
  message: string,
  extras: ErrorExtras = {},
): ApiError {
  return { error: { code, message, requestId, ...extras } };
}

export function errorResponse(
  c: Context<Env>,
  status: ContentfulStatusCode,
  code: ErrorCode,
  message: string,
  extras: ErrorExtras = {},
) {
  return c.json(errorBody(c.get("requestId"), code, message, extras), status);
}

const HOOK_TOKEN_PATH = /^(\/v1\/hooks\/[^/?#]+\/)[^/?#]+/;
const SHARE_ID_PATH = /^(\/v1\/(?:pages|shares|requests)\/)[^/?#]+/;

export function redactLogPath(path: string): string {
  if (path.startsWith("/v1/hooks/"))
    return path.replace(HOOK_TOKEN_PATH, "$1-");
  if (
    path.startsWith("/v1/pages/") ||
    path.startsWith("/v1/shares/") ||
    path.startsWith("/v1/requests/")
  )
    return path.replace(SHARE_ID_PATH, "$1-");
  return path;
}

/** Gives each request an id, a logger that carries it, and one log line when it finishes. */
export function requestContext(
  log: Logger,
  trustedProxyHops = 1,
  replayStore?: SignatureReplayStore,
  extension?: ServerExtension,
  appOrigin?: string,
): MiddlewareHandler<Env> {
  return async (c, next) => {
    const requestId = crypto.randomUUID();
    const started = performance.now();
    c.set("requestId", requestId);
    c.set("log", log.child({ requestId }));
    c.set("trustedProxyHops", trustedProxyHops);
    if (appOrigin) c.set("appOrigin", appOrigin);
    if (replayStore) c.set("replayStore", replayStore);
    if (extension) c.set("extension", extension);
    c.header("x-request-id", requestId);
    await next();
    c.get("log").info(
      {
        method: c.req.method,
        path: redactLogPath(c.req.path),
        status: c.res.status,
        ms: Math.round(performance.now() - started),
      },
      "request",
    );
  };
}

const MAX_BODY_BYTES = 64 * 1024;

/** Refuses a body over `maxSize` bytes: by default 64 KB, enough for any JSON request but the vault's. */
export function limitBody<E extends Env = Env>(
  maxSize = MAX_BODY_BYTES,
): MiddlewareHandler<E> {
  return bodyLimit({
    maxSize,
    onError: (c) =>
      errorResponse(
        c,
        413,
        "payload_too_large",
        `Request bodies are limited to ${maxSize} bytes.`,
      ),
  });
}

const protocol = validator();

function checked<Name extends keyof Definitions & string>(
  name: Name,
  text: string,
): Definitions[Name] {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new ApiFailure(400, "bad_request", "The body is not JSON.");
  }
  const result = protocol.validate(name, value);
  if (!result.ok)
    throw new ApiFailure(
      400,
      "bad_request",
      `The body is not a valid ${name}: ${result.problems.join("; ")}.`,
    );
  return result.value;
}

/** Reads a JSON body and checks it against the named protocol definition before any handler sees it. */
export async function readBody<Name extends keyof Definitions & string>(
  c: Context,
  name: Name,
): Promise<Definitions[Name]> {
  return checked(name, await c.req.text());
}

/** Like readBody, for routes whose body may be left out; undefined when it was. */
export async function readOptionalBody<Name extends keyof Definitions & string>(
  c: Context,
  name: Name,
): Promise<Definitions[Name] | undefined> {
  const text = await c.req.text();
  return text.trim() ? checked(name, text) : undefined;
}

export function badRequest(message: string): ApiFailure {
  return new ApiFailure(400, "bad_request", message);
}

/** `value` as one of `values`, the protocol's list for what `name` may be, or a refusal saying so. */
export function oneOf<T extends string>(
  name: string,
  value: string,
  values: readonly T[],
): T {
  const known = values.find((each) => each === value);
  if (known === undefined)
    throw badRequest(`${name} is one of ${values.join(", ")}.`);
  return known;
}

export function unauthorized(message: string): ApiFailure {
  return new ApiFailure(401, "unauthorized", message);
}

export function forbidden(message: string): ApiFailure {
  return new ApiFailure(403, "forbidden", message);
}

export function conflict(message: string): ApiFailure {
  return new ApiFailure(409, "conflict", message);
}

export function notFound(message: string): ApiFailure {
  return new ApiFailure(404, "not_found", message);
}
