import type { SignInRemoval } from "@sikemux/protocol";
import { sql, type Kysely } from "kysely";

import { audit } from "../audit.ts";
import type { Tables } from "../db.ts";
import type { Logger } from "../log.ts";
import { retryLater } from "../retry.ts";
import { ClerkRefusal, endSessionInClerk, type ClerkBackend } from "./clerk.ts";
import { addressHash, domainOf, type DroppedSeatProofs } from "./proofs.ts";

const normalAddress = (email: string) => email.trim().toLowerCase();

/**
 * Removes org-linked work emails and matching connected accounts from Clerk once a seat ends,
 * promoting another verified address to primary first when needed and keeping at least one
 * sign-in method intact so nobody is locked out.
 */
export async function removeOrgSignIns(
  db: Kysely<Tables>,
  clerk: ClerkBackend,
  proofKey: Buffer | null,
  log: Logger,
  dropped: DroppedSeatProofs,
): Promise<void> {
  const orgDomains = new Set(dropped.orgDomains);
  for (const userId of dropped.userIds) {
    const hashes = dropped.droppedByUser.get(userId) ?? [];
    if (orgDomains.size === 0 && hashes.length === 0) continue;

    const matches = (email: string) => {
      const domain = domainOf(email);
      if (domain && orgDomains.has(domain)) return true;
      if (proofKey && hashes.length > 0) {
        const hashed = addressHash(proofKey, email);
        if (hashes.some((entry) => entry.equals(hashed))) return true;
      }
      return false;
    };

    try {
      const signIns = await clerk.signIns(userId);
      if (!signIns) continue;

      const matchedAddresses = signIns.addresses.filter((address) =>
        matches(address.email),
      );
      const matchedEmails = new Set(
        matchedAddresses.map((address) => normalAddress(address.email)),
      );
      const matchedAccounts = signIns.externalAccounts.filter(
        (account) =>
          (account.email && matches(account.email)) ||
          (account.email && matchedEmails.has(normalAddress(account.email))),
      );
      if (matchedAddresses.length === 0 && matchedAccounts.length === 0)
        continue;

      const remainingAddresses = signIns.addresses.filter(
        (address) => !matchedAddresses.includes(address),
      );
      const primaryMatched = matchedAddresses.find(
        (address) => address.id === signIns.primaryAddressId,
      );
      const replacementPrimary = primaryMatched
        ? (remainingAddresses.find((address) => address.verified) ?? null)
        : null;

      const addressesToRemove =
        primaryMatched && !replacementPrimary
          ? matchedAddresses.filter(
              (address) => address.id !== primaryMatched.id,
            )
          : matchedAddresses;
      const accountsToRemove =
        primaryMatched && !replacementPrimary
          ? matchedAccounts.filter(
              (account) =>
                normalAddress(account.email) !==
                normalAddress(primaryMatched.email),
            )
          : matchedAccounts;

      const keptAddresses = signIns.addresses.filter(
        (address) => !addressesToRemove.includes(address) && address.signsIn,
      );
      const keptAccounts = signIns.externalAccounts.filter(
        (account) => !accountsToRemove.includes(account),
      );
      const keptPhones = signIns.phones.filter((phone) => phone.signsIn);
      const remainingWays =
        keptAddresses.length +
        keptAccounts.length +
        keptPhones.length +
        signIns.wallets.length;

      if (
        remainingWays === 0 ||
        (addressesToRemove.length === 0 && accountsToRemove.length === 0)
      ) {
        log.info(
          { orgId: dropped.orgId, userId },
          "kept org work sign-in because no other sign-in remains",
        );
        continue;
      }

      if (replacementPrimary) {
        try {
          await clerk.setPrimaryAddress(userId, replacementPrimary.id);
        } catch (error) {
          if (error instanceof ClerkRefusal) {
            log.warn(
              { err: error, orgId: dropped.orgId, userId },
              "Clerk refused to switch primary address before removing org work sign-in",
            );
            continue;
          }
          throw error;
        }
      }

      const removedProvidersByEmail = new Map<string, string>();
      const removedStandaloneAccounts: typeof accountsToRemove = [];
      const removedEmailSet = new Set(
        addressesToRemove.map((address) => normalAddress(address.email)),
      );

      for (const account of accountsToRemove) {
        try {
          await clerk.removeExternalAccount(userId, account.id);
        } catch (error) {
          if (error instanceof ClerkRefusal) {
            log.warn(
              { err: error, orgId: dropped.orgId, userId },
              "Clerk refused to remove org connected account",
            );
            continue;
          }
          throw error;
        }
        const normalized = normalAddress(account.email);
        if (normalized && removedEmailSet.has(normalized))
          removedProvidersByEmail.set(normalized, account.provider);
        else removedStandaloneAccounts.push(account);
      }

      const recorded: {
        id: string;
        domain: string;
        provider: string | null;
      }[] = [];

      for (const address of addressesToRemove) {
        try {
          await clerk.removeAddress(address.id);
        } catch (error) {
          if (error instanceof ClerkRefusal) {
            log.warn(
              { err: error, orgId: dropped.orgId, userId },
              "Clerk refused to remove org work address",
            );
            continue;
          }
          throw error;
        }
        const domain = domainOf(address.email) ?? "";
        if (domain) {
          recorded.push({
            id: address.id,
            domain,
            provider:
              removedProvidersByEmail.get(normalAddress(address.email)) ?? null,
          });
        }
      }

      for (const account of removedStandaloneAccounts) {
        const domain = domainOf(account.email) ?? "";
        if (domain) {
          recorded.push({
            id: account.id,
            domain,
            provider: account.provider,
          });
        }
      }

      for (const entry of recorded) {
        await db
          .insertInto("sign_in_removals")
          .values({
            user_id: userId,
            address_id: entry.id,
            domain: entry.domain,
            org_name: dropped.orgName,
            provider: entry.provider,
            told_at: null,
            end_sessions_from: null,
            swept_from: null,
            address_seen_id: null,
          })
          .onConflict((oc) =>
            oc.columns(["user_id", "address_id"]).doUpdateSet({
              domain: entry.domain,
              org_name: dropped.orgName,
              provider: entry.provider,
              told_at: null,
            }),
          )
          .execute();
        await audit(db, {
          userId,
          actor: "system",
          action: "account.work_sign_in_removed",
          subject: dropped.orgId,
          detail: {
            domain: entry.domain,
            ...(entry.provider ? { provider: entry.provider } : {}),
          },
        });
      }
    } catch (error) {
      log.warn(
        { err: error, orgId: dropped.orgId, userId },
        "removing org work sign-ins in Clerk failed",
      );
    }
  }
}

/** Ends at Clerk, by their own ids, the sessions the API recorded but could not end yet. */
export async function retryEndedSessions(
  db: Kysely<Tables>,
  clerk: ClerkBackend,
  log: Logger,
  limit: number,
): Promise<void> {
  const due = await db
    .selectFrom("ended_sessions")
    .select("session_id")
    .where("ended_at", "is", null)
    .where("clerk_retry_at", "<=", sql<Date>`now()`)
    .orderBy("clerk_retry_at")
    .limit(limit)
    .execute();
  for (const { session_id } of due) {
    await db.transaction().execute(async (trx) => {
      const row = await trx
        .selectFrom("ended_sessions")
        .select(["user_id", "clerk_attempts"])
        .where("session_id", "=", session_id)
        .where("ended_at", "is", null)
        .forUpdate()
        .skipLocked()
        .executeTakeFirst();
      if (!row) return;
      try {
        await endSessionInClerk(clerk, session_id);
      } catch (error) {
        const attempts = row.clerk_attempts + 1;
        await trx
          .updateTable("ended_sessions")
          .set({
            clerk_attempts: attempts,
            clerk_retry_at: retryLater(
              log,
              { service: "Clerk", what: "end a session the API ended" },
              { error, attempts, userId: row.user_id },
            ),
          })
          .where("session_id", "=", session_id)
          .execute();
        return;
      }
      await trx
        .updateTable("ended_sessions")
        .set({ ended_at: sql<Date>`clock_timestamp()` })
        .where("session_id", "=", session_id)
        .execute();
    });
  }
}

/** What was taken off since the person last asked, marked told. */
export async function takeRemovals(
  db: Kysely<Tables>,
  userId: string,
): Promise<SignInRemoval[]> {
  const rows = await db
    .updateTable("sign_in_removals")
    .set({ told_at: new Date() })
    .where("user_id", "=", userId)
    .where("told_at", "is", null)
    .returning(["domain", "org_name", "provider", "removed_at"])
    .execute();
  return rows
    .sort((a, b) => a.removed_at.getTime() - b.removed_at.getTime())
    .map((row) => ({
      domain: row.domain,
      orgName: row.org_name,
      provider: row.provider,
      removedAt: row.removed_at.toISOString(),
    }));
}
