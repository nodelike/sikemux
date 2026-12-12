import {
  createHash,
  createHmac,
  randomBytes,
  timingSafeEqual,
} from "node:crypto";
import type {
  BugReportChallenge,
  BugReportPow,
  BugReportRequest,
  BugReportResponse,
} from "@sikemux/protocol";
import { Hono } from "hono";

import type { Services } from "../app.ts";
import { optionalIdentity } from "../auth.ts";
import {
  ApiFailure,
  badRequest,
  readBody,
  unauthorized,
  type Env,
} from "../http.ts";
import { callerAddress, clientAddress, limit } from "../limits.ts";
import type { Logger } from "../log.ts";
import type { FiledIssue } from "./githubApp.ts";

const HOUR_MS = 60 * 60_000;
const DAY_MS = 24 * 60 * 60_000;
const DEDUPE_WINDOW_MS = 15 * 60_000;
const POW_TTL_MS = 5 * 60_000;
const DEFAULT_POW_DIFFICULTY = 17;
const TURNSTILE_VERIFY_URL =
  "https://challenges.cloudflare.com/turnstile/v0/siteverify";
const TURNSTILE_TIMEOUT_MS = 10_000;

export interface TurnstileVerifier {
  verify(token: string, remoteIp: string | null, log: Logger): Promise<boolean>;
}

type Fetch = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

export function cloudflareTurnstileVerifier(
  secretKey: string,
  fetcher: Fetch = fetch,
): TurnstileVerifier {
  return {
    async verify(token, remoteIp, log) {
      const form = new URLSearchParams({
        secret: secretKey,
        response: token,
      });
      if (remoteIp) form.set("remoteip", remoteIp);

      let response: Response;
      try {
        response = await fetcher(TURNSTILE_VERIFY_URL, {
          method: "POST",
          headers: {
            "content-type": "application/x-www-form-urlencoded",
          },
          body: form.toString(),
          signal: AbortSignal.timeout(TURNSTILE_TIMEOUT_MS),
        });
      } catch (error) {
        log.warn({ err: error }, "failed to reach Cloudflare Turnstile");
        throw new ApiFailure(
          503,
          "unavailable",
          "Could not verify Turnstile token right now. Try again shortly.",
        );
      }

      if (!response.ok) {
        log.warn(
          { status: response.status },
          "Cloudflare Turnstile returned non-2xx",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          "Turnstile verification is temporarily unavailable. Try again shortly.",
        );
      }

      const data = (await response.json().catch(() => null)) as {
        success?: unknown;
      } | null;
      return data?.success === true;
    },
  };
}

/** Counts leading zero bits in a digest, MSB-first. */
export function leadingZeroBits(digest: Uint8Array): number {
  let bits = 0;
  for (const byte of digest) {
    if (byte === 0) {
      bits += 8;
    } else {
      bits += Math.clz32(byte) - 24;
      break;
    }
  }
  return bits;
}

export interface PowManager {
  issue(): BugReportChallenge;
  verifyAndConsume(pow: BugReportPow, installId: string): void;
}

/**
 * Issues and verifies short-lived HMAC-signed SHA-256 proof-of-work challenges
 * for signed-out desktop installs.
 */
export function createPowManager(options: {
  secret: Buffer;
  difficulty?: number;
  ttlMs?: number;
  now?: () => number;
}): PowManager {
  const difficulty = options.difficulty ?? DEFAULT_POW_DIFFICULTY;
  const ttlMs = options.ttlMs ?? POW_TTL_MS;
  const now = options.now ?? Date.now;
  const spent = new Map<string, number>();

  const sign = (payload: string): string =>
    createHmac("sha256", options.secret).update(payload).digest("base64url");

  const sweep = (currentMs: number) => {
    for (const [token, expiresAtMs] of spent) {
      if (expiresAtMs <= currentMs) spent.delete(token);
    }
  };

  return {
    issue(): BugReportChallenge {
      const expiresAtMs = now() + ttlMs;
      const expiresAtSec = Math.floor(expiresAtMs / 1000);
      const nonceId = randomBytes(16).toString("hex");
      const payload = `v1.${expiresAtSec}.${difficulty}.${nonceId}`;
      const challenge = `${payload}.${sign(payload)}`;
      return {
        challenge,
        difficulty,
        expiresAt: new Date(expiresAtSec * 1000).toISOString(),
      };
    },

    verifyAndConsume(pow: BugReportPow, installId: string): void {
      const parts = pow.challenge.split(".");
      if (parts.length !== 5 || parts[0] !== "v1") {
        throw badRequest("The proof-of-work challenge is malformed.");
      }
      const [, expiresStr, diffStr, nonceId, providedMac] = parts;
      if (!expiresStr || !diffStr || !nonceId || !providedMac) {
        throw badRequest("The proof-of-work challenge is malformed.");
      }
      if (!/^\d+$/.test(expiresStr) || !/^\d+$/.test(diffStr)) {
        throw badRequest("The proof-of-work challenge is malformed.");
      }
      const payload = `v1.${expiresStr}.${diffStr}.${nonceId}`;
      const expectedMac = sign(payload);
      const a = Buffer.from(providedMac, "utf8");
      const b = Buffer.from(expectedMac, "utf8");
      if (a.length !== b.length || !timingSafeEqual(a, b)) {
        throw badRequest("The proof-of-work challenge signature is invalid.");
      }

      const currentMs = now();
      const expiresAtMs = Number(expiresStr) * 1000;
      if (currentMs >= expiresAtMs) {
        throw badRequest(
          "The proof-of-work challenge has expired; request a new one.",
        );
      }

      const requiredBits = Number(diffStr);
      if (spent.has(pow.challenge)) {
        throw badRequest(
          "This proof-of-work challenge was already used; request a new one.",
        );
      }

      const digest = createHash("sha256")
        .update(`${pow.challenge}:${installId}:${pow.nonce}`)
        .digest();
      if (leadingZeroBits(digest) < requiredBits) {
        throw badRequest(
          "The proof-of-work solution does not meet the required difficulty.",
        );
      }

      if (spent.size > 10_000) sweep(currentMs);
      spent.set(pow.challenge, expiresAtMs);
    },
  };
}

function sha256Hex(value: string): string {
  return createHash("sha256").update(value).digest("hex");
}

function effectiveDedupeKey(report: BugReportRequest): string {
  if (report.dedupeKey) return report.dedupeKey;
  const normalized = `${report.area ?? ""}\0${report.title.trim().toLowerCase()}`;
  return `auto:${sha256Hex(normalized).slice(0, 32)}`;
}

interface QuotaBucket {
  key: string;
  max: number;
  windowMs: number;
}

export function bugReportRoutes(
  services: Pick<
    Services,
    | "database"
    | "verifier"
    | "limiter"
    | "bugBot"
    | "bugReportGate"
    | "bugPow"
    | "turnstile"
  >,
) {
  const {
    database: { db },
    verifier,
    limiter,
    bugBot,
    bugReportGate,
    bugPow,
    turnstile,
  } = services;
  const inFlight = new Map<string, Promise<FiledIssue>>();

  const assertNotPaused = () => {
    if (bugReportGate.channels.size === 0 || bugReportGate.dailyCap === 0) {
      throw new ApiFailure(
        503,
        "unavailable",
        "In-app bug reporting is temporarily unavailable. Open in GitHub instead.",
      );
    }
  };

  return new Hono<Env>()
    .post(
      "/challenge",
      limit<Env>(limiter, "bug-challenge", 30, clientAddress),
      (c) => {
        assertNotPaused();
        c.header("cache-control", "no-store");
        return c.json(bugPow.issue());
      },
    )
    .post("/", async (c) => {
      assertNotPaused();
      const identity = await optionalIdentity(c, verifier, db);
      const report = await readBody(c, "BugReportRequest");
      if (
        report.channel &&
        !bugReportGate.channels.has(report.channel.toLowerCase())
      ) {
        throw new ApiFailure(
          503,
          "unavailable",
          `In-app bug reporting is unavailable on the ${report.channel} channel right now. Open in GitHub instead.`,
        );
      }
      const ipSubnet = clientAddress(c);

      let reporterRaw: string;
      let verifiedCreditHandle: string | undefined;
      let buckets: QuotaBucket[];

      if (identity) {
        reporterRaw = `user:${identity.userId}`;
        verifiedCreditHandle = report.creditGithubHandle;
        buckets = [
          {
            key: `bug-report:user:hour:${identity.userId}`,
            max: 5,
            windowMs: HOUR_MS,
          },
          {
            key: `bug-report:user:day:${identity.userId}`,
            max: 15,
            windowMs: DAY_MS,
          },
        ];
      } else if (report.installId && report.pow) {
        bugPow.verifyAndConsume(report.pow, report.installId);
        reporterRaw = `install:${report.installId}`;
        buckets = [
          {
            key: `bug-report:install:hour:${report.installId}`,
            max: 2,
            windowMs: HOUR_MS,
          },
          {
            key: `bug-report:install-ip:hour:${ipSubnet}`,
            max: 3,
            windowMs: HOUR_MS,
          },
        ];
      } else if (report.turnstileToken) {
        if (!turnstile) {
          throw new ApiFailure(
            503,
            "unavailable",
            "Web bug report verification is not configured on this server.",
          );
        }
        const ok = await turnstile.verify(
          report.turnstileToken,
          callerAddress(c),
          c.get("log"),
        );
        if (!ok) {
          throw unauthorized(
            "Turnstile verification failed. Refresh and try again.",
          );
        }
        reporterRaw = `web:${ipSubnet}`;
        buckets = [
          {
            key: `bug-report:web-ip:hour:${ipSubnet}`,
            max: 2,
            windowMs: HOUR_MS,
          },
          {
            key: `bug-report:web-ip:day:${ipSubnet}`,
            max: 5,
            windowMs: DAY_MS,
          },
        ];
      } else {
        throw unauthorized(
          "Bug reports require a sign-in token, installId with a solved pow challenge, or a turnstileToken.",
        );
      }

      const reporterHash = sha256Hex(reporterRaw);
      const dedupeKey = effectiveDedupeKey(report);
      const dedupeCutoff = new Date(Date.now() - DEDUPE_WINDOW_MS);

      const existing = await db
        .selectFrom("bug_reports")
        .select(["github_issue_number", "github_issue_url"])
        .where("reporter_hash", "=", reporterHash)
        .where("dedupe_key", "=", dedupeKey)
        .where("created_at", ">=", dedupeCutoff)
        .orderBy("created_at", "desc")
        .limit(1)
        .executeTakeFirst();

      if (existing) {
        const response: BugReportResponse = {
          issueNumber: existing.github_issue_number,
          issueUrl: existing.github_issue_url,
          deduplicated: true,
        };
        return c.json(response, 200);
      }

      const flightKey = `${reporterHash}:${dedupeKey}`;
      const pending = inFlight.get(flightKey);
      if (pending) {
        const filed = await pending;
        const response: BugReportResponse = {
          issueNumber: filed.issueNumber,
          issueUrl: filed.issueUrl,
          deduplicated: true,
        };
        return c.json(response, 200);
      }

      for (const bucket of buckets) {
        if (limiter.exceeded(bucket.key, bucket.max)) {
          throw new ApiFailure(
            429,
            "rate_limited",
            "Too many bug reports submitted; please try again later.",
            {},
            limiter.retryAfterSeconds(bucket.key, 3600),
          );
        }
      }

      if (!bugBot) {
        throw new ApiFailure(
          503,
          "unavailable",
          "Bug reporting is not configured on this server (SIKEMUX_BUG_BOT_APP_ID, SIKEMUX_BUG_BOT_INSTALLATION_ID, and SIKEMUX_BUG_BOT_PRIVATE_KEY are unset).",
        );
      }

      const recent = await db
        .selectFrom("bug_reports")
        .select((eb) => eb.fn.countAll<string>().as("count"))
        .where("created_at", ">=", new Date(Date.now() - DAY_MS))
        .executeTakeFirstOrThrow();
      if (Number(recent.count) + inFlight.size >= bugReportGate.dailyCap) {
        throw new ApiFailure(
          503,
          "unavailable",
          "In-app bug reporting is temporarily unavailable (daily cap reached). Open in GitHub instead.",
        );
      }

      for (const bucket of buckets) {
        limiter.allow(bucket.key, bucket.max, bucket.windowMs);
      }

      const task = (async () => {
        const filed = await bugBot.fileIssue(report, {
          verifiedCreditHandle,
          log: c.get("log"),
        });
        await db
          .insertInto("bug_reports")
          .values({
            github_issue_number: filed.issueNumber,
            github_issue_url: filed.issueUrl,
            reporter_hash: reporterHash,
            dedupe_key: dedupeKey,
          })
          .execute();
        return filed;
      })();

      inFlight.set(flightKey, task);
      try {
        const filed = await task;
        const response: BugReportResponse = {
          issueNumber: filed.issueNumber,
          issueUrl: filed.issueUrl,
        };
        return c.json(response, 201);
      } finally {
        if (inFlight.get(flightKey) === task) {
          inFlight.delete(flightKey);
        }
      }
    });
}
