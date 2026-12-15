import type { Account, TeamAccess } from "@sikemux/protocol";
import type { Hono } from "hono";
import type { Kysely, Transaction } from "kysely";

import type { ClerkBackend } from "./account/clerk.ts";
import type { Services } from "./app.ts";
import type { Actor } from "./audit.ts";
import type { Database, Tables } from "./db.ts";
import type { Env } from "./http.ts";
import type { Hub } from "./live/hub.ts";
import type { Logger } from "./log.ts";
import type { Migration } from "./migrations.ts";

export interface AccountMergeConflict {
  provider: string;
  targetSubscriptionId: string;
  targetProviderSubscriptionId: string;
  sourceSubscriptionId: string;
  sourceProviderSubscriptionId: string;
}

export interface AccountMergeExtensionResult {
  orgs: number;
  billingChanged: boolean;
  billingConflicts: AccountMergeConflict[];
}

/**
 * Additive composition seam for extensions built on top of the MIT solo server.
 * Every hook is optional and falls back to solo behavior when omitted.
 */
export interface ServerExtension {
  /** Extra CORS request headers allowed by the extension. */
  extraCorsHeaders?: readonly string[];
  /** Mounted before the per-IP rate limiter (for external webhooks with their own limits). */
  registerPreLimitRoutes?: (app: Hono<Env>, services: Services) => void;
  /** Mounted after CORS and before the global JSON body cap (for routes with custom body limits). */
  registerRawBodyRoutes?: (app: Hono<Env>, services: Services) => void;
  /** Mounted after the global JSON body cap alongside core /v1 routes. */
  registerRoutes?: (app: Hono<Env>, services: Services) => void;

  /** Plan summary returned by GET /v1/account and POST /v1/account/restore (defaults to "free"). */
  accountPlan?: (
    db: Kysely<Tables>,
    userId: string,
  ) => Promise<Account["plan"]>;
  /** Team access mode returned by GET /v1/account and POST /v1/account/restore (defaults to "shut"). */
  accountTeamAccess?: (
    db: Kysely<Tables>,
    userId: string,
  ) => Promise<TeamAccess>;

  /** Runs inside markDeleted before tombstoning devices; returns extra audit detail fields. */
  onBeforeDeleteAccount?: (
    trx: Transaction<Tables>,
    userId: string,
    actor: Actor,
    options: { handOver: boolean },
  ) => Promise<Record<string, unknown>>;
  /** Whether the account holds open external subscriptions that delay purge. */
  hasOpenSubscriptions?: (
    db: Kysely<Tables>,
    userId: string,
  ) => Promise<boolean>;
  /** Runs after markDeleted commits. */
  onAfterDeleteAccount?: (
    db: Kysely<Tables>,
    log: Logger,
    userId: string,
  ) => Promise<void>;
  /** Whether a deleted account is still allowed to restore (defaults to true). */
  canRestoreAccount?: (
    trx: Transaction<Tables>,
    userId: string,
  ) => Promise<boolean>;
  /** Runs after restoreAccount commits. */
  onAfterRestoreAccount?: (
    db: Kysely<Tables>,
    log: Logger,
    userId: string,
  ) => Promise<void>;
  /** Runs inside purgeAccounts before deleting the user row. */
  onBeforePurgeAccount?: (
    trx: Transaction<Tables>,
    userId: string,
  ) => Promise<{ orgs: number }>;
  /** Runs during pruneHistory to prune extension-owned ephemeral records. */
  onPruneHistory?: (db: Kysely<Tables>) => Promise<{ folds: number }>;

  /** Runs inside mergeAccount to migrate extension-owned records. */
  onMergeAccount?: (
    trx: Transaction<Tables>,
    sourceUserId: string,
    targetUserId: string,
  ) => Promise<AccountMergeExtensionResult>;
  /** Runs after mergeAccount commits via Clerk webhook. */
  onAfterMergeAccount?: (
    db: Kysely<Tables>,
    clerk: ClerkBackend | null,
    log: Logger,
    params: {
      sourceUserId: string;
      targetUserId: string;
      billingConflicts: AccountMergeConflict[];
    },
  ) => Promise<void>;
  /** Runs on Clerk user.updated webhook. */
  onClerkUserUpdated?: (
    db: Kysely<Tables>,
    clerk: ClerkBackend | null,
    log: Logger,
    userId: string,
  ) => Promise<void>;

  /** Runs inside registerDevice when a new host joins an account. */
  onHostRegistered?: (
    trx: Transaction<Tables>,
    userId: string,
    hostKey: string,
  ) => Promise<void>;
  /** Runs inside removeDevice when a host is removed. */
  onHostRemoved?: (trx: Transaction<Tables>, hostKey: string) => Promise<void>;
  /** Runs inside setVaultPqKey when a host updates its ML-KEM-768 key. */
  onHostPqKeyChanged?: (
    trx: Transaction<Tables>,
    userId: string,
  ) => Promise<void>;

  /** Runs when a host connects or disconnects on /v1/live. */
  onHostPresenceChanged?: (
    db: Kysely<Tables>,
    hub: Hub,
    userId: string,
    isStopping: () => boolean,
  ) => Promise<void>;

  /** Runs once during startServer startup after opening the database. */
  onStart?: (database: Database, log: Logger) => Promise<void>;
  /** Runs on startServer's 60-second background sweep timer. */
  onSweep?: (database: Database, log: Logger) => Promise<void>;

  /** Additional SQL migrations appended after core migrations. */
  extraMigrations?: () => Promise<Migration[]>;
}
