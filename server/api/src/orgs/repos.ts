import type {
  OrgRepoRequest,
  OrgRepoRequestList,
  OrgRepoRule,
  OrgRepoRuleKind,
  OrgRepoRuleList,
} from "@sikemux/protocol";
import type { Context } from "hono";
import { Hono } from "hono";
import { sql, type Kysely, type Selectable } from "kysely";

import type { Person } from "../account/clerk.ts";
import { audit } from "../audit.ts";
import { allow, type AuthEnv } from "../auth.ts";
import type { Tables } from "../db.ts";
import { appendEvents } from "../events/log.ts";
import { badRequest, conflict, notFound, readBody } from "../http.ts";
import { perUser, type RateLimiter } from "../limits.ts";
import {
  idParam,
  membership,
  membersOf,
  orgIdOf,
  orgsChanged,
  requireRole,
  requireTeamPlan,
} from "./shared.ts";

const NO_RULE = "The org has no repository rule with that id.";
const NO_REQUEST = "The org has no repository request with that id.";
const MAX_ORG_REPO_RULES = 200;
const MAX_PENDING_REPO_REQUESTS = 200;

const HOST_NAME =
  /^(?=.{3,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;
const BAD_SEGMENT = /[\s*?#:@\\]/;

const CODE_HOSTS: Record<string, string> = {
  "github.com": "github.com",
  "ssh.github.com": "github.com",
  "bitbucket.org": "bitbucket.org",
  "ssh.bitbucket.org": "bitbucket.org",
  "altssh.bitbucket.org": "bitbucket.org",
  "gitlab.com": "gitlab.com",
  "altssh.gitlab.com": "gitlab.com",
};

const isDuplicate = (error: unknown) =>
  (error as { code?: string }).code === "23505";

export interface NormalizedRepoRule {
  kind: OrgRepoRuleKind;
  host: string;
  owner: string;
  repo: string | null;
}

export function repoRuleLabel(rule: {
  host: string;
  owner: string;
  repo: string | null;
}): string {
  return rule.repo
    ? `${rule.host}/${rule.owner}/${rule.repo}`
    : `${rule.host}/${rule.owner}`;
}

export function repoRuleBody(
  row: Selectable<Tables["org_repo_rules"]>,
): OrgRepoRule {
  return {
    id: row.id,
    kind: row.kind,
    host: row.host,
    owner: row.owner,
    repo: row.repo,
    createdAt: row.created_at.toISOString(),
  };
}

/**
 * Normalizes an admin-entered Git org prefix or repository address using the same host
 * canonicalization rules as `sikemux-git/src/remote.rs`.
 */
export function normalizeRepoRule(typed: string): NormalizedRepoRule {
  const invalid = () =>
    badRequest(
      `${JSON.stringify(typed)} is not a Git org prefix or repository address (for example github.com/acme or github.com/acme/web).`,
    );

  let raw = typed.trim();
  if (!raw) throw invalid();
  const cut = raw.search(/[?#]/);
  if (cut !== -1) raw = raw.slice(0, cut);
  raw = raw.replace(/\/+$/, "");
  if (raw.endsWith("/*")) raw = raw.slice(0, -2).replace(/\/+$/, "");
  if (raw.toLowerCase().endsWith(".git")) raw = raw.slice(0, -4);
  raw = raw.replace(/\/+$/, "");

  let scheme: string | null = null;
  const schemeAt = raw.indexOf("://");
  let rest = raw;
  if (schemeAt !== -1) {
    scheme = raw.slice(0, schemeAt).toLowerCase();
    rest = raw.slice(schemeAt + 3);
  }

  const at = rest.indexOf("@");
  const firstSlash = rest.indexOf("/");
  if (at !== -1 && (firstSlash === -1 || at < firstSlash)) {
    rest = rest.slice(at + 1);
  }

  let hostPart: string;
  let pathPart: string;
  if (scheme !== null) {
    const slash = rest.indexOf("/");
    if (slash === -1) throw invalid();
    hostPart = rest.slice(0, slash);
    pathPart = rest.slice(slash + 1);
  } else {
    const colon = rest.indexOf(":");
    const slash = rest.indexOf("/");
    if (colon !== -1 && (slash === -1 || colon < slash)) {
      const afterColon = rest.slice(colon + 1);
      const portSlash = /^(\d+)\/(.+)$/.exec(afterColon);
      if (portSlash?.[1] && portSlash[2]) {
        hostPart = `${rest.slice(0, colon)}:${portSlash[1]}`;
        pathPart = portSlash[2];
      } else {
        hostPart = rest.slice(0, colon);
        pathPart = afterColon;
      }
    } else if (slash !== -1) {
      hostPart = rest.slice(0, slash);
      pathPart = rest.slice(slash + 1);
    } else {
      throw invalid();
    }
  }

  let hostName = hostPart.toLowerCase();
  let port: number | null = null;
  const portColon = hostName.indexOf(":");
  if (portColon !== -1) {
    const parsed = Number(hostName.slice(portColon + 1));
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535)
      throw invalid();
    port = parsed;
    hostName = hostName.slice(0, portColon);
  }

  if (!HOST_NAME.test(hostName)) throw invalid();

  const ssh = scheme === null || scheme.includes("ssh");
  const defaultPort = ssh
    ? 22
    : scheme === "http"
      ? 80
      : scheme === "git"
        ? 9418
        : 443;
  const canonicalHost = CODE_HOSTS[hostName];
  const host = canonicalHost
    ? canonicalHost
    : port !== null && port !== defaultPort
      ? `${hostName}:${port}`
      : hostName;

  const segments = pathPart
    .replace(/^\/+|\/+$/g, "")
    .split("/")
    .filter(Boolean)
    .map((segment) => segment.toLowerCase());

  if (segments.length === 0) throw invalid();
  for (const segment of segments) {
    if (
      segment === "." ||
      segment === ".." ||
      BAD_SEGMENT.test(segment) ||
      [...segment].some((ch) => ch.charCodeAt(0) < 32)
    )
      throw invalid();
  }

  const owner = segments[0];
  if (!owner || owner.length > 256) throw invalid();

  if (segments.length === 1) {
    return { kind: "git_org", host, owner, repo: null };
  }

  const repo = segments.slice(1).join("/");
  if (repo.length > 256) throw invalid();
  return { kind: "repo", host, owner, repo };
}

export interface NormalizedRepoAddress {
  kind: "repo";
  host: string;
  owner: string;
  repo: string;
}

export function normalizeRepoAddress(typed: string): NormalizedRepoAddress {
  let raw = typed.trim();
  const schemeAt = raw.indexOf("://");
  const subpathAt = raw.indexOf("//", schemeAt === -1 ? 0 : schemeAt + 3);
  if (subpathAt !== -1) raw = raw.slice(0, subpathAt);
  const parsed = normalizeRepoRule(raw);
  if (parsed.kind !== "repo" || !parsed.repo) {
    throw badRequest(
      `${JSON.stringify(typed)} is not a repository address (for example github.com/acme/web).`,
    );
  }
  return {
    kind: "repo",
    host: parsed.host,
    owner: parsed.owner,
    repo: parsed.repo,
  };
}

export function repoMatchesRules(
  target: Pick<NormalizedRepoAddress, "host" | "owner" | "repo">,
  rules: readonly Pick<
    NormalizedRepoRule,
    "kind" | "host" | "owner" | "repo"
  >[],
): boolean {
  return rules.some(
    (rule) =>
      rule.host === target.host &&
      rule.owner === target.owner &&
      (rule.kind === "git_org" ||
        (rule.kind === "repo" && rule.repo === target.repo)),
  );
}

function repoRequestBody(
  row: Selectable<Tables["org_repo_requests"]>,
  named: Map<string, Person>,
): OrgRepoRequest {
  return {
    id: row.id,
    target: row.target,
    status: row.status,
    requestedBy: named.get(row.requested_by)?.name ?? null,
    decidedBy: row.decided_by
      ? (named.get(row.decided_by)?.name ?? null)
      : null,
    createdAt: row.created_at.toISOString(),
    decidedAt: row.decided_at ? row.decided_at.toISOString() : null,
  };
}

/** Admin-managed allowed Git org prefixes and single repositories for an org. */
export function repoRoutes(db: Kysely<Tables>, limiter: RateLimiter) {
  const managing = async (
    c: Context<AuthEnv>,
    trx: Kysely<Tables>,
    orgId: string,
    { live = true } = {},
  ) => {
    const { role } = await membership(trx, orgId, c.get("identity").userId, {
      lock: true,
    });
    requireRole(role, ["owner", "admin"]);
    if (live) await requireTeamPlan(trx, orgId);
  };

  return new Hono<AuthEnv>()
    .get("/:orgId/repos", async (c) => {
      const orgId = orgIdOf(c);
      await membership(db, orgId, c.get("identity").userId);
      const rows = await db
        .selectFrom("org_repo_rules")
        .selectAll()
        .where("org_id", "=", orgId)
        .orderBy("created_at")
        .orderBy("id")
        .execute();
      const body: OrgRepoRuleList = { rules: rows.map(repoRuleBody) };
      return c.json(body);
    })
    .post("/:orgId/repos", perUser(limiter, "org-repo-rule", 30), async (c) => {
      const { userId } = c.get("identity");
      const orgId = orgIdOf(c);
      const { target } = await readBody(c, "OrgRepoRuleAdd");
      const rule = normalizeRepoRule(target);
      const label = repoRuleLabel(rule);
      const row = await db
        .transaction()
        .execute(async (trx) => {
          await managing(c, trx, orgId);
          const { count } = await trx
            .selectFrom("org_repo_rules")
            .select((eb) => eb.fn.countAll<string>().as("count"))
            .where("org_id", "=", orgId)
            .executeTakeFirstOrThrow();
          if (Number(count) >= MAX_ORG_REPO_RULES)
            throw conflict(
              `An org can allow at most ${MAX_ORG_REPO_RULES} Git orgs and repositories. Remove one to add another.`,
            );
          const created = await trx
            .insertInto("org_repo_rules")
            .values({
              org_id: orgId,
              kind: rule.kind,
              host: rule.host,
              owner: rule.owner,
              repo: rule.repo,
              added_by: userId,
            })
            .returningAll()
            .executeTakeFirstOrThrow();
          const pending = await trx
            .selectFrom("org_repo_requests")
            .select(["id", "target"])
            .where("org_id", "=", orgId)
            .where("status", "=", "pending")
            .execute();
          const coveredIds = pending
            .filter((req) => {
              try {
                return repoMatchesRules(normalizeRepoAddress(req.target), [
                  created,
                ]);
              } catch {
                return false;
              }
            })
            .map((req) => req.id);
          if (coveredIds.length > 0) {
            await trx
              .updateTable("org_repo_requests")
              .set({
                status: "approved",
                decided_by: userId,
                decided_at: sql<Date>`now()`,
              })
              .where("id", "in", coveredIds)
              .execute();
          }
          await audit(trx, {
            userId,
            actor: `user:${userId}`,
            action: "org.repo_rule_added",
            subject: orgId,
            detail: {
              ruleId: created.id,
              kind: created.kind,
              host: created.host,
              owner: created.owner,
              repo: created.repo,
              repoRule: label,
            },
          });
          const members = await membersOf(trx, orgId);
          await orgsChanged(trx, members);
          await appendEvents(
            trx,
            members.map((memberId) => ({
              userId: memberId,
              type: "shares.changed" as const,
            })),
          );
          return created;
        })
        .catch((error: unknown) => {
          if (isDuplicate(error))
            throw conflict(`The org already allows ${label}.`);
          throw error;
        });
      return c.json(repoRuleBody(row), 201);
    })
    .delete(
      "/:orgId/repos/:ruleId",
      perUser(limiter, "org-repo-rule", 30),
      async (c) => {
        const { userId } = c.get("identity");
        const orgId = orgIdOf(c);
        const ruleId = idParam(c, "ruleId", NO_RULE);
        await db.transaction().execute(async (trx) => {
          await managing(c, trx, orgId, { live: false });
          const row = await trx
            .deleteFrom("org_repo_rules")
            .where("org_id", "=", orgId)
            .where("id", "=", ruleId)
            .returningAll()
            .executeTakeFirst();
          if (!row) throw notFound(NO_RULE);
          await audit(trx, {
            userId,
            actor: `user:${userId}`,
            action: "org.repo_rule_removed",
            subject: orgId,
            detail: {
              ruleId: row.id,
              kind: row.kind,
              host: row.host,
              owner: row.owner,
              repo: row.repo,
              repoRule: repoRuleLabel(row),
            },
          });
          const members = await membersOf(trx, orgId);
          await orgsChanged(trx, members);
          await appendEvents(
            trx,
            members.map((memberId) => ({
              userId: memberId,
              type: "shares.changed" as const,
            })),
          );
        });
        return c.body(null, 204);
      },
    );
}

/** Member repository approval requests and owner/admin approve/deny actions. */
export function repoRequestRoutes(
  db: Kysely<Tables>,
  limiter: RateLimiter,
  people: (c: Context<AuthEnv>, ids: string[]) => Promise<Map<string, Person>>,
) {
  return new Hono<AuthEnv>()
    .get("/:orgId/repo-requests", async (c) => {
      const { userId } = c.get("identity");
      const orgId = orgIdOf(c);
      const { role } = await membership(db, orgId, userId);
      let query = db
        .selectFrom("org_repo_requests")
        .selectAll()
        .where("org_id", "=", orgId)
        .where("status", "=", "pending");
      if (role !== "owner" && role !== "admin") {
        query = query.where("requested_by", "=", userId);
      }
      const rows = await query.orderBy("created_at").orderBy("id").execute();
      const userIds = [
        ...new Set(
          rows.flatMap((row) =>
            row.decided_by
              ? [row.requested_by, row.decided_by]
              : [row.requested_by],
          ),
        ),
      ];
      const named = await people(c, userIds);
      const body: OrgRepoRequestList = {
        requests: rows.map((row) => repoRequestBody(row, named)),
      };
      return c.json(body);
    })
    .post(
      "/:orgId/repo-requests",
      perUser(limiter, "org-repo-request", 30),
      async (c) => {
        const { userId } = c.get("identity");
        const orgId = orgIdOf(c);
        const { target } = await readBody(c, "OrgRepoRequestCreate");
        const address = normalizeRepoAddress(target);
        const label = repoRuleLabel(address);
        const row = await db
          .transaction()
          .execute(async (trx) => {
            await membership(trx, orgId, userId, { lock: true });
            await requireTeamPlan(trx, orgId);
            const rules = await trx
              .selectFrom("org_repo_rules")
              .select(["kind", "host", "owner", "repo"])
              .where("org_id", "=", orgId)
              .execute();
            if (repoMatchesRules(address, rules)) {
              throw conflict(`The org already allows ${label}.`);
            }
            const { count } = await trx
              .selectFrom("org_repo_requests")
              .select((eb) => eb.fn.countAll<string>().as("count"))
              .where("org_id", "=", orgId)
              .where("status", "=", "pending")
              .executeTakeFirstOrThrow();
            if (Number(count) >= MAX_PENDING_REPO_REQUESTS) {
              throw conflict(
                `This org already has ${MAX_PENDING_REPO_REQUESTS} pending repository requests. Ask an admin to review them first.`,
              );
            }
            const created = await trx
              .insertInto("org_repo_requests")
              .values({
                org_id: orgId,
                requested_by: userId,
                target: label,
                status: "pending",
              })
              .returningAll()
              .executeTakeFirstOrThrow();
            await audit(trx, {
              userId,
              actor: `user:${userId}`,
              action: "org.repo_request_created",
              subject: orgId,
              detail: {
                requestId: created.id,
                repoRule: label,
              },
            });
            await appendEvents(trx, [
              { userId, type: "shares.changed" as const },
            ]);
            return created;
          })
          .catch((error: unknown) => {
            if (isDuplicate(error)) {
              throw conflict(
                `Approval has already been requested for ${label}.`,
              );
            }
            throw error;
          });
        const named = await people(c, [row.requested_by]);
        return c.json(repoRequestBody(row, named), 201);
      },
    )
    .post(
      "/:orgId/repo-requests/:requestId/approve",
      allow("session"),
      perUser(limiter, "org-repo-request-decide", 30),
      async (c) => {
        const { userId } = c.get("identity");
        const orgId = orgIdOf(c);
        const requestId = idParam(c, "requestId", NO_REQUEST);
        const row = await db.transaction().execute(async (trx) => {
          const { role } = await membership(trx, orgId, userId, { lock: true });
          requireRole(role, ["owner", "admin"]);
          await requireTeamPlan(trx, orgId);
          const existing = await trx
            .selectFrom("org_repo_requests")
            .selectAll()
            .where("org_id", "=", orgId)
            .where("id", "=", requestId)
            .executeTakeFirst();
          if (!existing) throw notFound(NO_REQUEST);
          if (existing.status !== "pending") {
            throw conflict("That repository request was already decided.");
          }
          const address = normalizeRepoAddress(existing.target);
          const alreadyExact = await trx
            .selectFrom("org_repo_rules")
            .select("id")
            .where("org_id", "=", orgId)
            .where("kind", "=", "repo")
            .where("host", "=", address.host)
            .where("owner", "=", address.owner)
            .where("repo", "=", address.repo)
            .executeTakeFirst();
          if (!alreadyExact) {
            const { count } = await trx
              .selectFrom("org_repo_rules")
              .select((eb) => eb.fn.countAll<string>().as("count"))
              .where("org_id", "=", orgId)
              .executeTakeFirstOrThrow();
            if (Number(count) >= MAX_ORG_REPO_RULES) {
              throw conflict(
                `An org can allow at most ${MAX_ORG_REPO_RULES} Git orgs and repositories. Remove one to add another.`,
              );
            }
            await trx
              .insertInto("org_repo_rules")
              .values({
                org_id: orgId,
                kind: "repo",
                host: address.host,
                owner: address.owner,
                repo: address.repo,
                added_by: userId,
              })
              .execute();
          }
          const updated = await trx
            .updateTable("org_repo_requests")
            .set({
              status: "approved",
              decided_by: userId,
              decided_at: sql<Date>`now()`,
            })
            .where("org_id", "=", orgId)
            .where("id", "=", requestId)
            .returningAll()
            .executeTakeFirstOrThrow();
          await audit(trx, {
            userId: updated.requested_by,
            actor: `user:${userId}`,
            action: "org.repo_request_approved",
            subject: orgId,
            detail: {
              requestId: updated.id,
              repoRule: updated.target,
            },
          });
          const members = await membersOf(trx, orgId);
          await orgsChanged(trx, members);
          await appendEvents(
            trx,
            members.map((memberId) => ({
              userId: memberId,
              type: "shares.changed" as const,
            })),
          );
          return updated;
        });
        const named = await people(c, [...new Set([row.requested_by, userId])]);
        return c.json(repoRequestBody(row, named));
      },
    )
    .post(
      "/:orgId/repo-requests/:requestId/deny",
      allow("session"),
      perUser(limiter, "org-repo-request-decide", 30),
      async (c) => {
        const { userId } = c.get("identity");
        const orgId = orgIdOf(c);
        const requestId = idParam(c, "requestId", NO_REQUEST);
        const row = await db.transaction().execute(async (trx) => {
          const { role } = await membership(trx, orgId, userId, { lock: true });
          requireRole(role, ["owner", "admin"]);
          const existing = await trx
            .selectFrom("org_repo_requests")
            .selectAll()
            .where("org_id", "=", orgId)
            .where("id", "=", requestId)
            .executeTakeFirst();
          if (!existing) throw notFound(NO_REQUEST);
          if (existing.status !== "pending") {
            throw conflict("That repository request was already decided.");
          }
          const updated = await trx
            .updateTable("org_repo_requests")
            .set({
              status: "denied",
              decided_by: userId,
              decided_at: sql<Date>`now()`,
            })
            .where("org_id", "=", orgId)
            .where("id", "=", requestId)
            .returningAll()
            .executeTakeFirstOrThrow();
          await audit(trx, {
            userId: updated.requested_by,
            actor: `user:${userId}`,
            action: "org.repo_request_denied",
            subject: orgId,
            detail: {
              requestId: updated.id,
              repoRule: updated.target,
            },
          });
          await appendEvents(trx, [
            { userId: updated.requested_by, type: "shares.changed" as const },
          ]);
          return updated;
        });
        const named = await people(c, [...new Set([row.requested_by, userId])]);
        return c.json(repoRequestBody(row, named));
      },
    );
}
