import { createHash, randomBytes } from "node:crypto";
import type {
  FoldCatch,
  FoldIntent,
  FoldPreview,
  FoldWhy,
  OrgRole,
} from "@sikemux/protocol";
import { Hono } from "hono";
import { sql, type Kysely, type Transaction } from "kysely";

import type { Services } from "../app.ts";
import { audit } from "../audit.ts";
import { requireIdentity, requireRecentSignIn, type AuthEnv } from "../auth.ts";
import type { Tables } from "../db.ts";
import { appendEvent, appendEvents } from "../events/log.ts";
import {
  ApiFailure,
  conflict,
  forbidden,
  notFound,
  readBody,
} from "../http.ts";
import { perUser } from "../limits.ts";
import { makeDueCalls } from "../billing/calls.ts";
import {
  seatLimit,
  seatLimitsByOrg,
  seatsHeld,
  seatsHeldByOrg,
} from "../billing/seats.ts";
import { inviteTokenHash, seatsChanged } from "../orgs/shared.ts";
import { dropUnshared } from "../orgvault/projects.ts";
import { refusalOf, type SignUpRefusal } from "./admission.ts";
import type { ClerkBackend, SignUp } from "./clerk.ts";
import { deleteInClerk } from "./deletion.ts";
import { catchWords, previewWords, waitingWords } from "./fold-words.ts";
import { addressHash, domainOf } from "./proofs.ts";

const INTENT_MINUTES = 10;
/** How long after signing up an account is still asked whether the person already has one. */
const NEW_MINUTES = 30;

const ROLE_RANK: Record<OrgRole, number> = { user: 0, admin: 1, owner: 2 };

const NO_FOLD = "That link no longer works: it expired or was already used.";
const NO_SEATS =
  "This account holds no org seats to move, so nothing was brought over.";
const NO_FREE_SEAT =
  "The org has no free seat: its Team plan lapsed or its seats were cut.";

const normalizeEmail = (address: string) => address.trim().toLowerCase();

const secretHash = (secret: string) =>
  createHash("sha256").update(secret).digest();

/**
 * What an account holds besides seats, by name. A fold only ever takes an account that holds
 * nothing else: anything here and both accounts stay as they are.
 */
export async function holdings(
  db: Kysely<Tables>,
  userId: string,
): Promise<string[]> {
  const { rows } = await sql<{ what: string }>`
    select what from (
      select 'a host or phone' as what where exists (select 1 from devices where user_id = ${userId})
        or exists (select 1 from removed_devices where user_id = ${userId})
      union all select 'a shared page' where exists (select 1 from shares where user_id = ${userId})
      union all select 'stashed items' where exists (select 1 from stash_items where user_id = ${userId})
      union all select 'webhooks' where exists (select 1 from hooks where user_id = ${userId})
      union all select 'a vault' where exists (select 1 from vaults where user_id = ${userId})
        or exists (select 1 from vault_uses where user_id = ${userId})
      union all select 'mods' where exists (select 1 from mod_counters where user_id = ${userId})
      union all select 'an org it made' where exists (select 1 from orgs where created_by = ${userId})
      union all select 'a purchase' where exists (select 1 from billing_customers where user_id = ${userId} or paid_by = ${userId})
        or exists (select 1 from billing_checkouts where opened_by = ${userId})
        or exists (select 1 from billing_people where user_id = ${userId})
      union all select 'an org project share' where exists (
        select 1 from org_shares join org_users on org_users.id = org_shares.member_id
        where org_users.user_id = ${userId})
      union all select 'org vault entries' where exists (select 1 from org_vaults where created_by = ${userId})
        or exists (select 1 from org_vault_keys where wrapped_by = ${userId})
        or exists (select 1 from org_vault_entries where updated_by = ${userId})
    ) held`.execute(db);
  return rows.map((row) => row.what);
}

function holdsTooMuch(held: string[]): ApiFailure {
  return conflict(
    `That account holds ${held.join(", ")}, so it can't be brought over. Both accounts stay as they are.`,
  );
}

async function inviteOrg(db: Kysely<Tables>, token: string | undefined) {
  if (!token) return null;
  return (
    (await db
      .selectFrom("org_invites")
      .innerJoin("orgs", "orgs.id", "org_invites.org_id")
      .select(["orgs.id", "orgs.name"])
      .where("token_hash", "=", inviteTokenHash(token))
      .where("accepted_at", "is", null)
      .where("revoked_at", "is", null)
      .where("expires_at", ">", sql<Date>`now()`)
      .executeTakeFirst()) ?? null
  );
}

async function orgName(db: Kysely<Tables>, orgId: string | null) {
  if (!orgId) return null;
  const org = await db
    .selectFrom("orgs")
    .select("name")
    .where("id", "=", orgId)
    .executeTakeFirst();
  return org?.name ?? null;
}

/** The org a proven address was proven for, by the account that holds the proof. */
async function proofOrg(db: Kysely<Tables>, key: Buffer, address: string) {
  const proof = await db
    .selectFrom("address_proofs")
    .leftJoin("orgs", "orgs.id", "address_proofs.org_id")
    .select(["orgs.id", "orgs.name"])
    .where("address_hash", "=", addressHash(key, address))
    .executeTakeFirst();
  return proof?.id && proof.name ? { id: proof.id, name: proof.name } : null;
}

async function signUpOf(clerk: ClerkBackend | null, userId: string) {
  const signUp = clerk ? await clerk.signUp(userId) : null;
  if (!signUp)
    throw new ApiFailure(
      503,
      "unavailable",
      "Sign-ins can't be read right now.",
    );
  return signUp;
}

/** A refused address is brought over, and so proven, only once Clerk has verified it. */
function provableAddress(found: SignUpRefusal): string {
  if (!found.verified)
    throw conflict(
      "This address isn't verified, so it can't be brought over. Delete this account, then sign in with your own Google or Apple.",
    );
  return found.address;
}

function verifiedAddress(signUp: SignUp): string {
  if (!signUp.email || !domainOf(signUp.email))
    throw conflict(
      "This account's sign-in has no verified address to bring over.",
    );
  return signUp.email;
}

interface Side {
  from: string;
  into: string;
}

interface FoldResult extends Side {
  email: string | null;
}

/**
 * Folds `from` into `into`, in one transaction that is safe to run twice: from's seats move to
 * into, keeping the higher role where both sit in one org; the work address's proof goes to into;
 * from is deleted, and Clerk is asked to delete its sign-in once this commits.
 */
async function fold(
  db: Kysely<Tables>,
  {
    foldId,
    secret,
    caller,
    address,
    proofKey,
  }: {
    foldId: string;
    secret: string;
    caller: string;
    /** The from side's verified address, read from Clerk before the transaction. */
    address: (side: Side) => Promise<string>;
    proofKey: Buffer;
  },
): Promise<FoldResult> {
  const intent = await openIntent(db, foldId, secret, caller, {
    allowDone: true,
  });
  const side = sideOf(intent, caller);
  const sideAddress = intent.done_at ? null : await address(side);
  return db.transaction().execute(async (trx) => {
    const locked = await trx
      .selectFrom("account_folds")
      .selectAll()
      .where("id", "=", intent.id)
      .forUpdate()
      .executeTakeFirstOrThrow();
    if (locked.done_at) {
      if (locked.from_user === caller || locked.into_user === caller)
        return {
          from: locked.from_user ?? "",
          into: locked.into_user ?? "",
          email: null,
        };
      throw notFound(NO_FOLD);
    }
    if (locked.expires_at <= new Date()) throw notFound(NO_FOLD);
    await trx
      .insertInto("users")
      .values({ id: caller })
      .onConflict((oc) => oc.column("id").doNothing())
      .execute();
    const users = await trx
      .selectFrom("users")
      .select(["id", "deleted_at"])
      .where("id", "in", [side.from, side.into])
      .orderBy("id")
      .forNoKeyUpdate()
      .execute();
    if (users.length !== 2 || users.some((user) => user.deleted_at))
      throw conflict(
        "One of the two accounts is deleted, so nothing was brought over.",
      );
    const held = await holdings(trx, side.from);
    if (held.length) throw holdsTooMuch(held);

    const email = sideAddress ?? "";
    const hash = locked.address_hash ?? addressHash(proofKey, email);
    if (sideAddress !== null && !hash.equals(addressHash(proofKey, email)))
      throw conflict(
        "The address on the account you just made changed since you started, so nothing was brought over. Start again from that account.",
      );
    const domain = locked.domain ?? domainOf(email) ?? "";
    const proven = await trx
      .selectFrom("address_proofs")
      .select("user_id")
      .where("address_hash", "=", hash)
      .executeTakeFirst();
    if (proven && proven.user_id !== side.from && proven.user_id !== side.into)
      throw conflict(
        "This address is verified on a third account, so nothing was brought over.",
      );

    const { seats, blockedInvite } = await moveSeats(
      trx,
      side,
      locked.why === "seat" && email ? normalizeEmail(email) : null,
      locked.id,
    );
    if (locked.why === "seat" && seats.length === 0)
      throw conflict(
        blockedInvite
          ? NO_FREE_SEAT
          : "The seat on that account was removed since you started, so nothing was brought over.",
      );
    const orgId = locked.org_id ?? (await seatOrg(trx, seats, domain));
    await trx
      .updateTable("address_proofs")
      .set({ user_id: side.into })
      .where("user_id", "=", side.from)
      .execute();
    await sql`
      insert into address_proofs (address_hash, user_id, domain, org_id, via)
      values (${hash}, ${side.into}, ${domain}, ${orgId}, 'fold')
      on conflict (address_hash) do update
        set user_id = excluded.user_id, domain = excluded.domain,
            org_id = coalesce(excluded.org_id, address_proofs.org_id), via = 'fold', proven_at = now()`.execute(
      trx,
    );

    await trx
      .updateTable("users")
      .set({
        deleted_at: sql<Date>`now()`,
        purge_after: sql<Date>`now()`,
        clerk_attempts: 0,
        clerk_retry_at: sql<Date>`now()`,
      })
      .where("id", "=", side.from)
      .execute();
    await appendEvent(trx, { userId: side.from, type: "account.deleted" });
    for (const userId of [side.from, side.into])
      await audit(trx, {
        userId,
        actor: `user:${caller}`,
        action: "account.folded",
        subject: locked.id,
        detail: {
          domain,
          why: locked.why,
          kept: userId === side.into,
          seats: seats.length,
        },
      });
    await trx
      .updateTable("account_folds")
      .set({
        from_user: side.from,
        into_user: side.into,
        address_hash: hash,
        domain,
        done_at: sql<Date>`now()`,
      })
      .where("id", "=", locked.id)
      .execute();
    return { ...side, email: sideAddress };
  });
}

/**
 * The org a seat fold's proof is made for: the one that has verified the address's domain, else
 * the one whose seat was taken first.
 */
async function seatOrg(
  trx: Transaction<Tables>,
  seats: { org_id: string; joined_at: Date }[],
  domain: string,
): Promise<string | null> {
  if (seats.length === 0) return null;
  const verifying = await trx
    .selectFrom("org_domains")
    .select("org_id")
    .where("domain", "=", domain)
    .where("verified_at", "is not", null)
    .where(
      "org_id",
      "in",
      seats.map((seat) => seat.org_id),
    )
    .executeTakeFirst();
  if (verifying) return verifying.org_id;
  const [first] = [...seats].sort(
    (a, b) => a.joined_at.getTime() - b.joined_at.getTime(),
  );
  return first?.org_id ?? null;
}

async function openEmailInvites(db: Kysely<Tables>, email: string) {
  return db
    .selectFrom("org_invites")
    .innerJoin("orgs", "orgs.id", "org_invites.org_id")
    .select(["orgs.id", "orgs.name"])
    .where("org_invites.email", "=", email)
    .where("org_invites.accepted_at", "is", null)
    .where("org_invites.revoked_at", "is", null)
    .where("org_invites.expires_at", ">", sql<Date>`now()`)
    .execute();
}

async function previewSeatNames(
  db: Kysely<Tables>,
  side: Side,
  inviteEmail: string | null,
): Promise<{ names: string[]; blockedInvite: boolean }> {
  const memberSeats = await db
    .selectFrom("org_users")
    .innerJoin("orgs", "orgs.id", "org_users.org_id")
    .select(["orgs.id", "orgs.name"])
    .where("org_users.user_id", "=", side.from)
    .execute();
  const orgNames = new Map(memberSeats.map((row) => [row.id, row.name]));
  let blockedInvite = false;

  if (inviteEmail) {
    const invites = await openEmailInvites(db, inviteEmail);
    const extraCounts = new Map<string, number>();
    const extraNames = new Map<string, string>();
    for (const invite of invites) {
      if (orgNames.has(invite.id)) continue;
      extraCounts.set(invite.id, (extraCounts.get(invite.id) ?? 0) + 1);
      extraNames.set(invite.id, invite.name);
    }
    const extraIds = [...extraCounts.keys()];
    if (extraIds.length > 0) {
      const intoMembers = await db
        .selectFrom("org_users")
        .select("org_id")
        .where("user_id", "=", side.into)
        .where("org_id", "in", extraIds)
        .execute();
      const intoSet = new Set(intoMembers.map((row) => row.org_id));
      const needSeatIds = extraIds.filter((id) => !intoSet.has(id));
      const [heldMap, limitMap] = needSeatIds.length
        ? await Promise.all([
            seatsHeldByOrg(db, needSeatIds),
            seatLimitsByOrg(db, needSeatIds),
          ])
        : [new Map<string, number>(), new Map<string, number>()];
      for (const [id, name] of extraNames) {
        const claimable =
          intoSet.has(id) ||
          (heldMap.get(id) ?? 0) - (extraCounts.get(id) ?? 0) <
            (limitMap.get(id) ?? 0);
        if (claimable) orgNames.set(id, name);
        else blockedInvite = true;
      }
    }
  }

  return {
    names: [...orgNames.values()].sort((a, b) => a.localeCompare(b)),
    blockedInvite,
  };
}

function highestRole(roles: OrgRole[]): OrgRole {
  return roles.reduce((best, role) =>
    ROLE_RANK[role] > ROLE_RANK[best] ? role : best,
  );
}

async function moveSeats(
  trx: Transaction<Tables>,
  { from, into }: Side,
  inviteEmail: string | null,
  foldId: string,
) {
  const memberOrgs = await trx
    .selectFrom("org_users")
    .select("org_id")
    .distinct()
    .where("user_id", "=", from)
    .execute();
  const inviteOrgs = inviteEmail
    ? await trx
        .selectFrom("org_invites")
        .select("org_id")
        .distinct()
        .where("email", "=", inviteEmail)
        .where("accepted_at", "is", null)
        .where("revoked_at", "is", null)
        .where("expires_at", ">", sql<Date>`now()`)
        .execute()
    : [];
  const orgIds = [
    ...new Set([
      ...memberOrgs.map((row) => row.org_id),
      ...inviteOrgs.map((row) => row.org_id),
    ]),
  ].sort();

  const seats: { org_id: string; joined_at: Date }[] = [];
  let blockedInvite = false;

  for (const org_id of orgIds) {
    await trx
      .selectFrom("orgs")
      .select("id")
      .where("id", "=", org_id)
      .forUpdate()
      .execute();
    const seat = await trx
      .selectFrom("org_users")
      .select(["id", "org_id", "role", "joined_at"])
      .where("org_id", "=", org_id)
      .where("user_id", "=", from)
      .executeTakeFirst();
    const invites = inviteEmail
      ? await trx
          .selectFrom("org_invites")
          .select(["id", "role", "invited_by", "created_at"])
          .where("org_id", "=", org_id)
          .where("email", "=", inviteEmail)
          .where("accepted_at", "is", null)
          .where("revoked_at", "is", null)
          .where("expires_at", ">", sql<Date>`now()`)
          .orderBy("created_at")
          .execute()
      : [];
    if (!seat && invites.length === 0) continue;

    const kept = await trx
      .selectFrom("org_users")
      .select(["id", "role"])
      .where("org_id", "=", org_id)
      .where("user_id", "=", into)
      .executeTakeFirst();

    const acceptInvites = async () => {
      if (invites.length === 0) return;
      await trx
        .updateTable("org_invites")
        .set({ accepted_by: into, accepted_at: sql<Date>`now()` })
        .where(
          "id",
          "in",
          invites.map((invite) => invite.id),
        )
        .execute();
    };

    if (seat) {
      const role = highestRole([
        seat.role,
        ...(kept ? [kept.role] : []),
        ...invites.map((invite) => invite.role),
      ]);
      if (!kept) {
        const doubled = await trx
          .deleteFrom("org_shares")
          .where("member_id", "=", seat.id)
          .where("project", "in", (eb) =>
            eb
              .selectFrom("org_shares")
              .select("project")
              .where("user_id", "=", into),
          )
          .executeTakeFirst();
        if (doubled.numDeletedRows > 0n) await dropUnshared(trx, seat.org_id);
        await trx
          .updateTable("org_users")
          .set({ user_id: into, role })
          .where("id", "=", seat.id)
          .execute();
      } else {
        if (role !== kept.role)
          await trx
            .updateTable("org_users")
            .set({ role })
            .where("id", "=", kept.id)
            .execute();
        await sql`
          insert into org_team_members (team_id, member_id)
          select team_id, ${kept.id} from org_team_members where member_id = ${seat.id}
          on conflict do nothing`.execute(trx);
        await trx.deleteFrom("org_users").where("id", "=", seat.id).execute();
      }
      await acceptInvites();
      seats.push(seat);
      await audit(trx, {
        userId: into,
        actor: `user:${into}`,
        action: "org.seat_moved",
        subject: org_id,
        detail: { role, merged: kept !== undefined },
      });
      continue;
    }

    const [firstInvite] = invites;
    if (!firstInvite) continue;
    const best = invites.reduce((chosen, invite) =>
      ROLE_RANK[invite.role] > ROLE_RANK[chosen.role] ? invite : chosen,
    );
    const earliest = firstInvite.created_at;
    if (kept) {
      await acceptInvites();
      const role = highestRole([kept.role, best.role]);
      if (role !== kept.role)
        await trx
          .updateTable("org_users")
          .set({ role })
          .where("id", "=", kept.id)
          .execute();
      seats.push({ org_id, joined_at: earliest });
      await audit(trx, {
        userId: into,
        actor: `user:${into}`,
        action: "org.seat_moved",
        subject: org_id,
        detail: { role, merged: true },
      });
      continue;
    }

    if (
      (await seatsHeld(trx, org_id)) - invites.length >=
      (await seatLimit(trx, org_id))
    ) {
      blockedInvite = true;
      continue;
    }
    await acceptInvites();
    await trx
      .insertInto("org_users")
      .values({
        org_id,
        user_id: into,
        role: best.role,
        invited_by: best.invited_by,
      })
      .execute();
    seats.push({ org_id, joined_at: earliest });
    await audit(trx, {
      userId: into,
      actor: `user:${into}`,
      action: "org.seat_moved",
      subject: org_id,
      detail: { role: best.role, merged: false },
    });
  }

  if (seats.length) {
    await seatsChanged(trx, [from]);
    await appendEvents(trx, [
      { userId: into, type: "plan.changed" },
      { userId: into, type: "orgs.changed", subject: foldId },
    ]);
  }
  return { seats, blockedInvite };
}

type IntentRow = {
  id: string;
  from_user: string | null;
  into_user: string | null;
  started_session: string | null;
  why: FoldWhy;
  org_id: string | null;
  done_at: Date | null;
};

async function openIntent(
  db: Kysely<Tables>,
  foldId: string,
  secret: string,
  caller: string,
  { allowDone = false } = {},
): Promise<IntentRow> {
  if (!/^[0-9a-f-]{36}$/.test(foldId)) throw notFound(NO_FOLD);
  const intent = await db
    .selectFrom("account_folds")
    .select([
      "id",
      "from_user",
      "into_user",
      "started_session",
      "why",
      "org_id",
      "done_at",
    ])
    .where("id", "=", foldId)
    .where("secret_hash", "=", secretHash(secret))
    .where((eb) =>
      allowDone
        ? eb.or([
            eb("done_at", "is not", null),
            eb("expires_at", ">", sql<Date>`now()`),
          ])
        : eb.and([
            eb("done_at", "is", null),
            eb("expires_at", ">", sql<Date>`now()`),
          ]),
    )
    .executeTakeFirst();
  if (!intent) throw notFound(NO_FOLD);
  if (
    !intent.done_at &&
    (intent.from_user === caller || intent.into_user === caller)
  )
    throw new ApiFailure(
      409,
      "same_account",
      "This is the account you started from. Sign in with your other account to confirm it.",
    );
  return intent;
}

function sideOf(intent: IntentRow, caller: string): Side {
  return intent.from_user
    ? { from: intent.from_user, into: intent.into_user ?? caller }
    : { from: caller, into: intent.into_user ?? caller };
}

export function foldRoutes({
  database: { db },
  signInVerifier,
  limiter,
  clerk,
  addressProofKey: proofKey,
  billing: { provider },
}: Pick<
  Services,
  | "database"
  | "signInVerifier"
  | "limiter"
  | "clerk"
  | "addressProofKey"
  | "billing"
>) {
  const refusal = async (userId: string, signUp: SignUp) => {
    const user = await db
      .selectFrom("users")
      .select("admitted_at")
      .where("id", "=", userId)
      .executeTakeFirst();
    return user?.admitted_at ? null : refusalOf(db, proofKey, userId, signUp);
  };

  const refusalOrg = async (found: SignUpRefusal) =>
    found.why === "domain"
      ? { id: found.orgId, name: found.orgName }
      : proofKey
        ? await proofOrg(db, proofKey, found.address)
        : null;

  /** The address a fold brings over: the refused one, else the main one. */
  const foldAddress = async (userId: string, signUp: SignUp) => {
    const found = await refusal(userId, signUp);
    return found ? provableAddress(found) : verifiedAddress(signUp);
  };

  const requireProofKey = () => {
    if (!proofKey)
      throw new ApiFailure(
        503,
        "unavailable",
        "Verifying work addresses is not set up on this server.",
      );
    return proofKey;
  };

  const requireAdmitted = async (userId: string) => {
    const user = await db
      .selectFrom("users")
      .select(["admitted_at", "deleted_at"])
      .where("id", "=", userId)
      .executeTakeFirst();
    if (!user?.admitted_at || user.deleted_at)
      throw forbidden(
        "The account that stays has to be one you already sign in to.",
      );
  };

  const recentSignIn = requireRecentSignIn();

  return new Hono<AuthEnv>()
    .use(
      "/fold/catch",
      requireIdentity(signInVerifier, db, { allowDeleted: true }),
    )
    .use("/fold/keep-new", requireIdentity(signInVerifier, db))
    .use("/fold/catch", perUser(limiter, "fold", 60))
    .use("/fold/keep-new", perUser(limiter, "fold", 60))
    .post("/fold/catch", async (c) => {
      const { userId } = c.get("identity");
      const { hint, inviteToken } = await readBody(c, "FoldCatchRequest");
      const quiet: FoldCatch = { ask: false, mustFold: false };
      const signUp = clerk ? await clerk.signUp(userId) : null;
      if (!signUp) return c.json(quiet);
      const deletion = await db
        .selectFrom("users")
        .select("purge_after")
        .where("id", "=", userId)
        .where("deleted_at", "is not", null)
        .executeTakeFirst();
      const found = await refusal(userId, signUp);
      if (found) {
        const org = await refusalOrg(found);
        const body: FoldCatch = {
          ask: true,
          mustFold: true,
          why: found.why,
          address: found.address,
          ...(org ? { orgName: org.name } : {}),
          ...(deletion?.purge_after
            ? { deletesAt: deletion.purge_after.toISOString() }
            : {}),
          ...catchWords({
            mustFold: true,
            why: found.why,
            address: found.address,
            orgName: org?.name,
          }),
        };
        return c.json(body);
      }
      if (deletion || !hint || !signUp.email) return c.json(quiet);
      if (Date.now() - signUp.createdAt.getTime() > NEW_MINUTES * 60_000)
        return c.json(quiet);
      const user = await db
        .selectFrom("users")
        .select("new_kept_at")
        .where("id", "=", userId)
        .executeTakeFirst();
      if (user?.new_kept_at) return c.json(quiet);
      const seats = await db
        .selectFrom("org_users")
        .select("id")
        .where("user_id", "=", userId)
        .executeTakeFirst();
      if (seats || (await holdings(db, userId)).length) return c.json(quiet);
      const org = hint === "invite" ? await inviteOrg(db, inviteToken) : null;
      const body: FoldCatch = {
        ask: true,
        mustFold: false,
        why: hint,
        address: signUp.email,
        ...(org ? { orgName: org.name } : {}),
        ...catchWords({
          mustFold: false,
          why: hint,
          address: signUp.email,
          orgName: org?.name,
        }),
      };
      return c.json(body);
    })
    .post("/fold/keep-new", async (c) => {
      const { userId } = c.get("identity");
      const signUp = clerk ? await clerk.signUp(userId) : null;
      if (signUp && (await refusal(userId, signUp)))
        throw conflict(
          "This address can't have an account of its own. Sign in with your own Google, Apple or email, and bring the address there.",
        );
      await sql`
        insert into users (id, new_kept_at) values (${userId}, now())
        on conflict (id) do update set new_kept_at = coalesce(users.new_kept_at, now())`.execute(
        db,
      );
      return c.body(null, 204);
    })
    .post(
      "/folds",
      requireIdentity(signInVerifier, db, { accept: ["session", "host"] }),
      perUser(limiter, "fold", 60),
      async (c, next) => {
        if (c.get("identity").via === "session") return recentSignIn(c, next);
        await next();
      },
      async (c) => {
        const key = requireProofKey();
        const { userId, sessionId, via } = c.get("identity");
        const { why, inviteToken } = await readBody(c, "FoldStart");
        if (via === "host" && why !== "seat")
          throw forbidden("A host can only start bringing an org seat.");
        const secret = randomBytes(32).toString("base64url");
        const base = {
          secret_hash: secretHash(secret),
          started_session: sessionId ?? null,
          why,
          expires_at: new Date(Date.now() + INTENT_MINUTES * 60_000),
        };
        let row;
        if (why === "seat") {
          await requireAdmitted(userId);
          row = await db
            .insertInto("account_folds")
            .values({ ...base, into_user: userId, org_id: null })
            .returning(["id", "expires_at"])
            .executeTakeFirstOrThrow();
        } else {
          const held = await holdings(db, userId);
          if (held.length) throw holdsTooMuch(held);
          const signUp = await signUpOf(clerk, userId);
          const found = await refusal(userId, signUp);
          if ((why === "domain" || why === "address") && found?.why !== why)
            throw conflict(
              "This account's address is not verified for an org.",
            );
          const address = found
            ? provableAddress(found)
            : verifiedAddress(signUp);
          const org = found
            ? await refusalOrg(found)
            : why === "invite"
              ? await inviteOrg(db, inviteToken)
              : null;
          await sql`insert into users (id) values (${userId}) on conflict do nothing`.execute(
            db,
          );
          row = await db
            .insertInto("account_folds")
            .values({
              ...base,
              from_user: userId,
              org_id: org?.id ?? null,
              address_hash: addressHash(key, address),
              domain: domainOf(address) ?? "",
            })
            .returning(["id", "expires_at"])
            .executeTakeFirstOrThrow();
        }
        c.get("log").info({ foldId: row.id, why }, "started a fold");
        const body: FoldIntent = {
          id: row.id,
          secret,
          expiresAt: row.expires_at.toISOString(),
          waitingWords: waitingWords(why),
        };
        return c.json(body, 201);
      },
    )
    .post(
      "/folds/:foldId/preview",
      requireIdentity(signInVerifier, db),
      perUser(limiter, "fold", 60),
      async (c) => {
        const { userId } = c.get("identity");
        const { secret } = await readBody(c, "FoldSecret");
        const intent = await openIntent(
          db,
          c.req.param("foldId"),
          secret,
          userId,
        );
        const side = sideOf(intent, userId);
        if (side.into !== intent.into_user || intent.from_user !== null)
          await requireAdmitted(side.into);
        const held = await holdings(db, side.from);
        if (held.length) throw holdsTooMuch(held);
        const address = await foldAddress(
          side.from,
          await signUpOf(clerk, side.from),
        );
        const kept = clerk ? await clerk.profile(side.into) : null;
        const { names: seatNames, blockedInvite } = await previewSeatNames(
          db,
          side,
          intent.why === "seat" ? normalizeEmail(address) : null,
        );
        if (intent.why === "seat" && seatNames.length === 0)
          throw conflict(blockedInvite ? NO_FREE_SEAT : NO_SEATS);
        const named = await orgName(db, intent.org_id);
        const fromApp = intent.started_session === null;
        const body: FoldPreview = {
          why: intent.why,
          address,
          keptName: kept?.name ?? null,
          ...(kept?.email ? { keptAddress: kept.email } : {}),
          orgName: named,
          seats: seatNames,
          ...(fromApp ? { fromApp: true } : {}),
          ...previewWords({
            why: intent.why,
            kept: kept?.email ?? kept?.name ?? null,
            orgName: named,
            seats: seatNames,
            fromApp,
          }),
        };
        return c.json(body);
      },
    )
    .post(
      "/folds/:foldId/confirm",
      requireIdentity(signInVerifier, db),
      perUser(limiter, "fold", 60),
      recentSignIn,
      async (c) => {
        const key = requireProofKey();
        const { userId } = c.get("identity");
        const { secret } = await readBody(c, "FoldSecret");
        const side = await fold(db, {
          foldId: c.req.param("foldId"),
          secret,
          caller: userId,
          proofKey: key,
          address: async (sides) => {
            if (sides.into === userId) await requireAdmitted(userId);
            return foldAddress(sides.from, await signUpOf(clerk, sides.from));
          },
        });
        const log = c.get("log");
        if (provider) await makeDueCalls(db, provider, log);
        log.info({ folded: side.from }, "folded an account");
        const deleted = side.from
          ? await deleteInClerk(db, clerk, log, side.from)
          : false;
        if (deleted && clerk && side.into && side.email) {
          await clerk
            .addVerifiedEmail(side.into, side.email)
            .catch((error: unknown) => {
              log.warn(
                { err: error, into: side.into },
                "attaching folded work address in Clerk failed",
              );
            });
        }
        return c.body(null, 204);
      },
    );
}
