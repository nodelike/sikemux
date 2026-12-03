import { createHmac } from "node:crypto";
import { sql, type Kysely } from "kysely";

import type { Tables } from "../db.ts";

/** The keyed hash a proven work address is kept as, so the address itself is never stored. */
export function addressHash(key: Buffer, address: string): Buffer {
  return createHmac("sha256", key)
    .update(address.trim().toLowerCase())
    .digest();
}

const withoutStanding = new Set<string>();

/** The store reviewers' demo account's addresses, whose password is shared, so they give no standing. */
export function giveNoStanding(addresses: readonly string[]) {
  withoutStanding.clear();
  for (const address of addresses)
    withoutStanding.add(address.trim().toLowerCase());
}

/**
 * The domain an address gives standing at, or null. Clerk's test mode verifies any `+clerk_test`
 * address with a fixed code and sends no mail, so one proves nothing about its domain; nor does
 * the demo account's.
 */
export function domainOf(address: string): string | null {
  const at = address.lastIndexOf("@");
  return at > 0 &&
    !/clerk_test/iu.test(address) &&
    !withoutStanding.has(address.trim().toLowerCase())
    ? address
        .slice(at + 1)
        .trim()
        .toLowerCase()
    : null;
}

export interface DroppedSeatProofs {
  orgId: string;
  orgName: string | null;
  orgDomains: string[];
  droppedByUser: Map<string, Buffer[]>;
  userIds: string[];
}

/**
 * A seat's end: the member's proofs made for that org, the ones at a domain it has proven, and,
 * once the member sits in no other org, the ones a fold made for no org, stop counting. Called
 * inside the transaction that ends the seat, before the org is gone.
 */
export async function dropSeatProofs(
  trx: Kysely<Tables>,
  orgId: string,
  userIds: readonly string[],
): Promise<DroppedSeatProofs> {
  if (userIds.length === 0)
    return {
      orgId,
      orgName: null,
      orgDomains: [],
      droppedByUser: new Map(),
      userIds: [],
    };
  const [org, domains, { rows }] = await Promise.all([
    trx
      .selectFrom("orgs")
      .select("name")
      .where("id", "=", orgId)
      .executeTakeFirst(),
    trx
      .selectFrom("org_domains")
      .select("domain")
      .where("org_id", "=", orgId)
      .where("verified_at", "is not", null)
      .execute(),
    sql<{ user_id: string; address_hash: Buffer }>`
      delete from address_proofs
      where user_id in (${sql.join(userIds)})
        and (
          org_id = ${orgId}
          or domain in (
            select domain from org_domains where org_id = ${orgId} and verified_at is not null
          )
          or (
            org_id is null and via = 'fold'
            and not exists (
              select 1 from org_users
              where org_users.user_id = address_proofs.user_id and org_users.org_id <> ${orgId}
            )
          )
        )
      returning user_id, address_hash`.execute(trx),
  ]);
  const droppedByUser = new Map<string, Buffer[]>();
  for (const row of rows) {
    const existing = droppedByUser.get(row.user_id);
    if (existing) existing.push(row.address_hash);
    else droppedByUser.set(row.user_id, [row.address_hash]);
  }
  return {
    orgId,
    orgName: org?.name ?? null,
    orgDomains: domains.map((row) => row.domain.toLowerCase()),
    droppedByUser,
    userIds: [...userIds],
  };
}
