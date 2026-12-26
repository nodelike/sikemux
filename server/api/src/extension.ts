import type {
  Account,
  Channel,
  DeviceRole,
  Platform,
  TeamAccess,
} from "@sikemux/protocol";
import type { Hono } from "hono";
import type { Kysely, Transaction } from "kysely";

import type { ClerkBackend } from "./account/clerk.ts";
import type { Services } from "./app.ts";
import type { Actor } from "./audit.ts";
import type { Identity, StandingCache } from "./auth.ts";
import type { AuthProvider } from "./auth-provider.ts";
import type { Config } from "./config.ts";
import type { Database, Tables } from "./db.ts";
import type { Env } from "./http.ts";
import type { Hub } from "./live/hub.ts";
import type { Logger } from "./log.ts";
import type { Migration } from "./migrations.ts";

export interface AuthProviderContext {
  config: Config;
  db: Kysely<Tables>;
  log: Logger;
  standingCache: StandingCache;
}

export interface DeviceRegistrationEvent {
  userId: string;
  key: string;
  role: DeviceRole;
  name: string;
  platform: Platform;
  channel: Channel | null;
  via: Identity["via"] | "code";
  added: boolean;
}

export type DeviceStandingResult =
  | { standing: true }
  | {
      standing: false;
      reason: "pending_approval" | "denied";
      message?: string;
    };

/**
 * Org-agnostic autonomy/YOLO policy shape exchanged through the MIT extension hook.
 * Extensions define their own policy modes and rule payloads without hardcoding
 * departments, groups, stages, or environments in core.
 */
export interface OrgAutonomyPolicy {
  orgId: string;
  mode: string;
  updatedAt: string;
  rules?: Record<string, unknown>;
}

export interface OrgAutonomyPolicyExtension {
  /** Reads active autonomy policies for every org this user belongs to. */
  getForUser?: (
    db: Kysely<Tables>,
    userId: string,
  ) => Promise<OrgAutonomyPolicy[]>;
  /** Reads the active autonomy policy for a single org, or null when unset. */
  getForOrg?: (
    db: Kysely<Tables>,
    orgId: string,
  ) => Promise<OrgAutonomyPolicy | null>;
  /** Persists or syncs an org autonomy policy change. */
  sync?: (
    db: Kysely<Tables>,
    userId: string,
    orgId: string,
    policy: OrgAutonomyPolicy,
  ) => Promise<OrgAutonomyPolicy>;
}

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

export type CloudStateScopeAction = "read" | "write" | "manage" | "bootstrap";

export interface CloudStateAuthorizedMember {
  userId: string;
  role: "owner" | "member";
}

export interface CloudStateScopeAccess {
  allowed: boolean;
  role: "owner" | "member";
  reason?: string;
  /** When set, restricts wrap recipients strictly to these currently authorized user IDs. */
  eligibleUserIds?: readonly string[];
}

export interface CloudStateScopeExtension {
  /**
   * Authorizes `userId` for a Cloud State scope (`project:<orgId>:<projectId>`, `org:<orgId>`, etc.).
   * Returning `null` falls back to the default MIT `scope_members` check.
   */
  authorize?: (
    db: Kysely<Tables> | Transaction<Tables>,
    params: {
      scopeId: string;
      userId: string;
      action: CloudStateScopeAction;
      wrapMemberUserIds?: readonly string[];
    },
  ) => Promise<CloudStateScopeAccess | null>;
  /**
   * Returns the authoritative active member list for a scope when managed by an extension
   * (e.g. derived from `ee_org_project_grants`). Returning `null` falls back to `scope_members`.
   */
  listAuthorizedMembers?: (
    db: Kysely<Tables> | Transaction<Tables>,
    scopeId: string,
  ) => Promise<CloudStateAuthorizedMember[] | null>;
  /**
   * Optional synchronization hook invoked inside a transaction when listing members or reading
   * the Key Transparency log so newly authorized users are bound in `scope_members` and KT.
   */
  syncScopeMembership?: (
    tx: Transaction<Tables>,
    scopeId: string,
    actorUserId: string,
  ) => Promise<void>;
}

/**
 * Additive composition seam for extensions built on top of the MIT solo server.
 * Every hook is optional and falls back to solo behavior when omitted.
 */
export interface ServerExtension {
  /** Optional custom authentication provider factory (required when AUTH_PROVIDER=oidc). */
  createAuthProvider?: (
    ctx: AuthProviderContext,
  ) => Promise<AuthProvider> | AuthProvider;

  /** Extra CORS request headers allowed by the extension. */
  extraCorsHeaders?: readonly string[];
  /** Optional Cloud State scope authorization and membership provider (e.g. EE project grants). */
  cloudStateScope?: CloudStateScopeExtension;
  /** Mounted before the per-IP rate limiter (for external webhooks with their own limits). */
  registerPreLimitRoutes?: (app: Hono<Env>, services: Services) => void;
  /** Optional middleware hook mounted after CORS and before /v1 routes (e.g. license entitlement & seat-cap guards). */
  registerMiddleware?: (app: Hono<Env>, services: Services) => void;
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

  /** Runs inside registerDevice for every device registration or update (hosts and clients). */
  onDeviceRegister?: (
    trx: Transaction<Tables>,
    event: DeviceRegistrationEvent,
  ) => Promise<void>;
  /**
   * Optional standing check for a registered device before granting signed HTTP, relay, or socket
   * access. Returning `{ standing: false, reason: "pending_approval" }` answers HTTP 403 with
   * error code `device_pending_approval`.
   */
  isDeviceStanding?: (
    db: Kysely<Tables>,
    params: { userId: string; key: string; role: DeviceRole },
  ) => Promise<DeviceStandingResult>;
  /** Optional org autonomy / YOLO policy extension hook. */
  orgAutonomyPolicy?: OrgAutonomyPolicyExtension;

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

/** Alias for ServerExtension emphasizing the additive API composition seam. */
export type ApiExtension = ServerExtension;
