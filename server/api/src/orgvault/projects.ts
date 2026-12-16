import { createHash } from "node:crypto";

import { sql, type RawBuilder, type Transaction } from "kysely";

import type { Tables } from "../db.ts";
import { forbidden } from "../http.ts";
import {
  ORG_KINDS,
  ORG_MEMORY_DROPS,
  ORG_MEMORY_WAITING,
  PROJECT_KINDS,
  PROJECT_MEMORY,
  PROJECT_MEMORY_DROPS,
  PROJECT_MEMORY_WAITING,
  type Member,
} from "./state.ts";
import { keepEnded, vaultChanged } from "./change.ts";

/**
 * The entry id of a project's `kind`: the first 32 hex of SHA-256 over `<kind>|<project key>`,
 * or for a member's waiting rules over `<kind>|<project key>|<membership>`. The org's own store
 * stands in `wide` for the project key.
 */
function entryIdOf(
  kind: string | RawBuilder<unknown>,
  project: RawBuilder<unknown>,
  membership: string | RawBuilder<unknown>,
) {
  const of = sql`case when ${kind}::text in (${PROJECT_MEMORY_WAITING}::text, ${ORG_MEMORY_WAITING}::text) then ${project} || '|' || ${membership}::text else ${project} end`;
  return sql<string>`substr(encode(sha256(convert_to(${kind} || '|' || ${of}, 'UTF8')), 'hex'), 1, 32)`;
}

/** What the org's own store is known by, in place of a project's key. */
const WIDE = "wide";

/** The entry id of the org's own store's `kind`, as {@link entryIdOf} works it out. */
export function orgEntryId(kind: string, membership?: string) {
  const of =
    kind === ORG_MEMORY_WAITING
      ? `${kind}|${WIDE}|${membership}`
      : `${kind}|${WIDE}`;
  return createHash("sha256").update(of, "utf8").digest("hex").slice(0, 32);
}

/**
 * Who may put an entry of the org's own store. Each kind goes only at its own id. Every member
 * writes their own waiting notes; the drops are the owners' and admins'; the store is too unless
 * the org lets every member add rules.
 */
async function allowOrgPut(
  trx: Transaction<Tables>,
  orgId: string,
  member: Member,
  id: string,
  kind: string,
) {
  if (id !== orgEntryId(kind, member.id))
    throw forbidden("The org's own store keeps each kind at one id.");
  if (member.role !== "user" || kind === ORG_MEMORY_WAITING) return;
  if (kind === ORG_MEMORY_DROPS)
    throw forbidden("Only an org's owner or admin may drop waiting notes.");
  const org = await trx
    .selectFrom("orgs")
    .select("rule_adding")
    .where("id", "=", orgId)
    .executeTakeFirstOrThrow();
  if (org.rule_adding !== "every_member")
    throw forbidden(
      "The org's owners and admins approve rules first: add it to the waiting list.",
    );
}

/**
 * Who may put an entry of `kind`. A shared project's entries go only at their own id while some
 * member shares the project with the org. A member's waiting rules are theirs alone to write, and
 * only while they share the project themselves; the drops are the owners' and admins', and the
 * store is too unless the org lets every member add rules; other kinds are the owners' and admins'.
 */
export async function allowPut(
  trx: Transaction<Tables>,
  orgId: string,
  member: Member,
  id: string,
  kind: string,
) {
  if (ORG_KINDS.includes(kind))
    return allowOrgPut(trx, orgId, member, id, kind);
  if (!PROJECT_KINDS.includes(kind) || kind === PROJECT_MEMORY_DROPS) {
    if (member.role === "user")
      throw forbidden("Only an org's owner or admin may change its vault.");
    if (kind !== PROJECT_MEMORY_DROPS) return;
  }
  const shared = await trx
    .selectFrom("org_shares")
    .innerJoin("org_users", "org_users.id", "org_shares.member_id")
    .select("org_shares.project")
    .where("org_users.org_id", "=", orgId)
    .where(entryIdOf(kind, sql.ref("org_shares.project"), member.id), "=", id)
    .$if(kind === PROJECT_MEMORY_WAITING, (query) =>
      query.where("org_users.id", "=", member.id),
    )
    .executeTakeFirst();
  if (!shared && kind === PROJECT_MEMORY_WAITING)
    throw forbidden(
      "Only a member who shares the project with the org may add to its waiting list.",
    );
  if (!shared)
    throw forbidden("No member shares a project with the org at that id.");
  if (member.role !== "user" || kind !== PROJECT_MEMORY) return;
  const org = await trx
    .selectFrom("orgs")
    .select("rule_adding")
    .where("id", "=", orgId)
    .executeTakeFirstOrThrow();
  if (org.rule_adding !== "every_member")
    throw forbidden(
      "The org's owners and admins approve rules first: add it to the waiting list.",
    );
}

/**
 * Removes the entries of projects no member shares with the org any more, the waiting rules of
 * members who left or no longer share that project themselves, and the waiting notes for the
 * org's own store of members who left.
 */
export async function dropUnshared(trx: Transaction<Tables>, orgId: string) {
  const vault = await trx
    .selectFrom("org_vaults")
    .select("org_id")
    .where("org_id", "=", orgId)
    .forUpdate()
    .executeTakeFirst();
  if (!vault) return;
  const dropped = await trx
    .deleteFrom("org_vault_entries")
    .where("org_id", "=", orgId)
    .where("kind", "in", PROJECT_KINDS)
    .where(({ not, exists, selectFrom }) =>
      not(
        exists(
          selectFrom("org_shares")
            .innerJoin("org_users", "org_users.id", "org_shares.member_id")
            .innerJoin(
              "org_users as writer",
              "writer.org_id",
              "org_users.org_id",
            )
            .select(sql`1`.as("one"))
            .where("org_users.org_id", "=", orgId)
            .where((eb) =>
              eb.or([
                eb("org_vault_entries.kind", "<>", PROJECT_MEMORY_WAITING),
                eb("org_users.id", "=", eb.ref("writer.id")),
              ]),
            )
            .whereRef(
              entryIdOf(
                sql.ref("org_vault_entries.kind"),
                sql.ref("org_shares.project"),
                sql.ref("writer.id"),
              ),
              "=",
              "org_vault_entries.id",
            ),
        ),
      ),
    )
    .returning(["id", "revision"])
    .execute();
  const left = await trx
    .deleteFrom("org_vault_entries")
    .where("org_id", "=", orgId)
    .where("kind", "=", ORG_MEMORY_WAITING)
    .where(({ not, exists, selectFrom }) =>
      not(
        exists(
          selectFrom("org_users")
            .select(sql`1`.as("one"))
            .where("org_users.org_id", "=", orgId)
            .whereRef(
              entryIdOf(
                sql.lit(ORG_MEMORY_WAITING),
                sql.lit(WIDE),
                sql.ref("org_users.id"),
              ),
              "=",
              "org_vault_entries.id",
            ),
        ),
      ),
    )
    .returning(["id", "revision"])
    .execute();
  dropped.push(...left);
  await keepEnded(trx, orgId, dropped);
  if (dropped.length) await vaultChanged(trx, orgId);
}
