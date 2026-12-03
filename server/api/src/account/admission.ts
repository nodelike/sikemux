import { sql, type Kysely } from "kysely";

import type { Verifier } from "../auth.ts";
import type { Tables } from "../db.ts";
import { ApiFailure, unauthorized } from "../http.ts";
import type { Logger } from "../log.ts";
import type { ClerkBackend, SignUp } from "./clerk.ts";
import { addressHash, domainOf } from "./proofs.ts";

/** Why a new account's sign-in address may not stand as an account of its own. */
export type Refusal =
  | { why: "domain"; domain: string; orgId: string; orgName: string }
  | { why: "address"; domain: string };

/** A sign-up's refusal, with the address on it that was refused. */
export type SignUpRefusal = Refusal & { address: string; verified: boolean };

const REFUSAL_SECONDS = 60;
const MAX_ADMITTED = 50_000;
const ADMITTED_TTL_MS = 60 * 60_000;
const MAX_REFUSED = 10_000;

const refusingSince = new WeakMap<Kysely<Tables>, Promise<Date | null>>();

/** When the migration that began refusing sign-ups ran here: accounts made before it stand. */
function sinceRefusing(db: Kysely<Tables>): Promise<Date | null> {
  let since = refusingSince.get(db);
  if (!since) {
    since = sql<{ applied_at: Date }>`
      select applied_at from schema_migrations where name = 'one_account'`
      .execute(db)
      .then(({ rows }) => rows[0]?.applied_at ?? null);
    since.catch(() => refusingSince.delete(db));
    refusingSince.set(db, since);
  }
  return since;
}

/**
 * Whether an address added at `addedAt` came after an org's owner said its domain is the org's,
 * or after the address was proven on an account (other than `exceptUser`, or only `ofUser`'s).
 * Either way it is someone's work address and opens no account. One added before this server
 * began refusing, or on an account made before then (`madeAt`), stands as it is.
 */
export async function workAddressRefusal(
  db: Kysely<Tables>,
  proofKey: Buffer | null,
  email: string,
  addedAt: Date,
  {
    exceptUser,
    ofUser,
    madeAt = addedAt,
  }: { exceptUser?: string; ofUser?: string; madeAt?: Date } = {},
): Promise<Refusal | null> {
  const domain = domainOf(email);
  if (!domain) return null;
  const since = await sinceRefusing(db);
  if (!since || madeAt < since) return null;
  const org = await db
    .selectFrom("org_domains")
    .innerJoin("orgs", "orgs.id", "org_domains.org_id")
    .select(["orgs.id", "orgs.name"])
    .where("org_domains.domain", "=", domain)
    .where("org_domains.ours_since", "<", addedAt)
    .executeTakeFirst();
  if (org) return { why: "domain", domain, orgId: org.id, orgName: org.name };
  if (!proofKey) return null;
  let proofs = db
    .selectFrom("address_proofs")
    .select("user_id")
    .where("address_hash", "=", addressHash(proofKey, email))
    .where("proven_at", "<", addedAt);
  if (exceptUser) proofs = proofs.where("user_id", "!=", exceptUser);
  if (ofUser) proofs = proofs.where("user_id", "=", ofUser);
  return (await proofs.executeTakeFirst()) ? { why: "address", domain } : null;
}

/** workAddressRefusal for an address known only by its own keyed hash and its domain's. */
export async function goneAddressRefusal(
  db: Kysely<Tables>,
  proofKey: Buffer,
  { address_hash, domain_hash }: { address_hash: Buffer; domain_hash: Buffer },
  addedAt: Date,
): Promise<Refusal | null> {
  const since = await sinceRefusing(db);
  if (!since || addedAt < since) return null;
  const domains = await db
    .selectFrom("org_domains")
    .innerJoin("orgs", "orgs.id", "org_domains.org_id")
    .select(["org_domains.domain", "orgs.id", "orgs.name"])
    .where("org_domains.ours_since", "<", addedAt)
    .execute();
  const org = domains.find((row) =>
    addressHash(proofKey, row.domain).equals(domain_hash),
  );
  if (org)
    return {
      why: "domain",
      domain: org.domain,
      orgId: org.id,
      orgName: org.name,
    };
  const proof = await db
    .selectFrom("address_proofs")
    .select("domain")
    .where("address_hash", "=", address_hash)
    .where("proven_at", "<", addedAt)
    .executeTakeFirst();
  return proof ? { why: "address", domain: proof.domain } : null;
}

/**
 * Whether any verified address on a sign-up keeps it from standing as an account of its own,
 * not only the main one: an address added and made main does not hide a work address. A sign-in
 * an account already had is never taken away by a proof made later.
 */
export async function refusalOf(
  db: Kysely<Tables>,
  proofKey: Buffer | null,
  userId: string,
  signUp: SignUp,
): Promise<SignUpRefusal | null> {
  for (const { email, verified, addedAt } of signUp.addresses) {
    const refusal = await workAddressRefusal(db, proofKey, email, addedAt, {
      exceptUser: userId,
      madeAt: signUp.createdAt,
    });
    if (refusal) return { ...refusal, address: email, verified };
  }
  return null;
}

export function refusalWords(refusal: Refusal): string {
  return refusal.why === "domain"
    ? `Addresses at ${refusal.domain} belong to ${refusal.orgName}, so one can't have a Sikemux account of its own. Sign in with your own Google, Apple or email instead, then bring the address to that account on app.sikemux.com.`
    : `This address is already verified on a Sikemux account, so it can't have one of its own. Sign in to that account with its own Google, Apple or email instead.`;
}

/** Records that an account may stand, making its users row if no route has yet. */
export async function markAdmitted(db: Kysely<Tables>, userId: string) {
  await sql`
    insert into users (id, admitted_at) values (${userId}, now())
    on conflict (id) do update set admitted_at = coalesce(users.admitted_at, now())`.execute(
    db,
  );
}

/**
 * The sign-up check every Clerk sign-in passes once. A host's or a phone's signed request is
 * already on a standing account, so only bearer tokens come through here.
 */
export function admittingVerifier(
  verifier: Verifier,
  db: Kysely<Tables>,
  clerk: ClerkBackend | null,
  proofKey: Buffer | null,
  log: Logger,
): Verifier {
  const admitted = new Map<string, number>();
  const refused = new Map<string, { until: number; words: string }>();
  if (!clerk)
    log.warn(
      "CLERK_SECRET_KEY is not set: every new account is admitted without checking its address",
    );

  const rememberAdmitted = (userId: string, now: number) => {
    admitted.delete(userId);
    if (admitted.size >= MAX_ADMITTED) {
      const oldest = admitted.keys().next().value;
      if (oldest !== undefined) admitted.delete(oldest);
    }
    admitted.set(userId, now + ADMITTED_TTL_MS);
  };

  const rememberRefused = (userId: string, words: string, now: number) => {
    refused.delete(userId);
    if (refused.size >= MAX_REFUSED) {
      for (const [id, entry] of refused)
        if (entry.until <= now) refused.delete(id);
      if (refused.size >= MAX_REFUSED) {
        const oldest = refused.keys().next().value;
        if (oldest !== undefined) refused.delete(oldest);
      }
    }
    refused.set(userId, { until: now + REFUSAL_SECONDS * 1000, words });
  };

  const check = async (userId: string) => {
    const row = await db
      .selectFrom("users")
      .select("admitted_at")
      .where("id", "=", userId)
      .executeTakeFirst();
    if (row?.admitted_at) return;
    const signUp = clerk ? await clerk.signUp(userId) : null;
    if (clerk && !signUp)
      throw unauthorized("This sign-in no longer exists. Sign in again.");
    const refusal = signUp
      ? await refusalOf(db, proofKey, userId, signUp)
      : null;
    if (refusal) {
      const words = refusalWords(refusal);
      rememberRefused(userId, words, Date.now());
      throw new ApiFailure(403, "address_proven", words);
    }
    await markAdmitted(db, userId);
  };

  return {
    async verify(token) {
      const identity = await verifier.verify(token);
      const now = Date.now();
      const until = admitted.get(identity.userId);
      if (until !== undefined) {
        if (until > now) {
          admitted.delete(identity.userId);
          admitted.set(identity.userId, until);
          return identity;
        }
        admitted.delete(identity.userId);
      }
      const held = refused.get(identity.userId);
      if (held && held.until > now)
        throw new ApiFailure(403, "address_proven", held.words);
      refused.delete(identity.userId);
      await check(identity.userId);
      rememberAdmitted(identity.userId, Date.now());
      return identity;
    },
  };
}
