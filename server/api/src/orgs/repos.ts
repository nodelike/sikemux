import type {
  OrgRepoRule,
  OrgRepoRuleKind,
  OrgRepoRuleList,
} from "@sikemux/protocol";
import type { Context } from "hono";
import { Hono } from "hono";
import type { Kysely, Selectable } from "kysely";

import { audit } from "../audit.ts";
import type { AuthEnv } from "../auth.ts";
import type { Tables } from "../db.ts";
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
const MAX_ORG_REPO_RULES = 200;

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
          await orgsChanged(trx, await membersOf(trx, orgId));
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
          await orgsChanged(trx, await membersOf(trx, orgId));
        });
        return c.body(null, 204);
      },
    );
}
