import type { Network } from "@sikemux/protocol";
import { Hono } from "hono";
import { cors } from "hono/cors";
import { etag } from "hono/etag";

import type { AppleSignIn } from "./account/apple.ts";
import {
  macSignInRoutes,
  type MacSignInExchange,
} from "./devices/mac-sign-in.ts";
import { followedRoutes } from "./account/followed.ts";
import { profileRoutes } from "./account/profile.ts";
import {
  reviewSignInRoutes,
  type ReviewAccount,
} from "./account/review-sign-in.ts";
import type { ClerkBackend } from "./account/clerk.ts";
import { accountRoutes } from "./account/routes.ts";
import { SignatureReplayStore, type Verifier } from "./auth.ts";
import {
  defaultClerkDiscoveryConfig,
  type AuthProvider,
  type IdentityDirectory,
  type SessionRevoker,
} from "./auth-provider.ts";
import type { Database } from "./db.ts";
import type { ServerExtension } from "./extension.ts";
import type { BugBot } from "./bugs/githubApp.ts";
import {
  bugReportRoutes,
  type PowManager,
  type TurnstileVerifier,
} from "./bugs/routes.ts";
import type { BugReportGate } from "./config.ts";
import { askInboxRoutes } from "./ask-inbox/routes.ts";
import { cloudStateRoutes } from "./cloud-state/routes.ts";
import { workLedgerRoutes } from "./work-ledger/routes.ts";
import { deviceRoutes } from "./devices/routes.ts";
import { healthRoutes } from "./health/routes.ts";
import type { HookHosts } from "./hooks/hosts.ts";
import { hookReceiveRoutes, hookRoutes } from "./hooks/routes.ts";
import { hostSignInRoutes } from "./host/routes.ts";
import {
  ApiFailure,
  errorResponse,
  limitBody,
  requestContext,
  type Env,
} from "./http.ts";
import type { Presence } from "./live/hub.ts";
import type { JoinSigner } from "./join/signer.ts";
import {
  clientAddress,
  DEFAULT_TRUSTED_PROXY_HOPS,
  limit,
  type RateLimiter,
} from "./limits.ts";
import type { Logger } from "./log.ts";
import { networkRoutes } from "./network/routes.ts";
import type { OauthBroker } from "./oauth-broker/providers.ts";
import { oauthBrokerRoutes } from "./oauth-broker/routes.ts";
import type { Places } from "./places.ts";
import type { PushSettings } from "./push/settings.ts";
import { relayAccessRoutes, type RelayAccess } from "./relay/access.ts";
import type { StashFiles } from "./stash/files.ts";
import { stashRoutes } from "./stash/routes.ts";
import { triggerRoutes } from "./triggers/routes.ts";
import { updateRoutes } from "./updates/routes.ts";
import { vaultRoutes } from "./vault/routes.ts";
import { modRoutes } from "./mods/routes.ts";
import type { Previews } from "./pages/preview/previews.ts";
import { previewRoutes } from "./pages/preview/routes.ts";
import { pageRoutes } from "./pages/routes.ts";
import type { PageViewBatcher } from "./pages/store.ts";
import { externalRequestRoutes } from "./requests/routes.ts";
import { clerkWebhookRoutes } from "./webhooks/clerk.ts";

export interface Services {
  database: Database;
  log: Logger;
  appOrigin: string;
  /** The API's own public origin, which webhook addresses start with. */
  apiOrigin: string;
  verifier: Verifier;
  limiter: RateLimiter;
  /** Number of trusted reverse proxies appending to X-Forwarded-For (defaults to 1). */
  trustedProxyHops?: number;
  /** Shared replay protection store for signed requests; defaults to a per-app Postgres-backed store. */
  replayStore?: SignatureReplayStore;
  /** Whether link previews are fetched, stored, and returned on stash items (defaults to true). */
  stashPreviewEnabled?: boolean;
  /** Whether stash routes and stash_items writes are enabled (defaults to true). */
  featureStash?: boolean;
  /** Whether webhook routes and hook_deliveries writes are enabled (defaults to true). */
  featureHooks?: boolean;
  /** Whether plaintext link-preview metadata (title, shared_by, kind) is stored on shared pages (defaults to true). */
  pagePreviewEnabled?: boolean;
  relayAccess: RelayAccess;
  /** Clerk's Backend API, or null when CLERK_SECRET_KEY is not set or AUTH_PROVIDER !== "clerk". */
  clerk: ClerkBackend | null;
  /** Active authentication provider seam (defaults to Clerk discovery when omitted in tests). */
  authProvider?: AuthProvider | undefined;
  /** Identity directory backing profiles, verified domains, and account deletion. */
  identityDirectory?: IdentityDirectory | null | undefined;
  /** Session revoker backing host/device removal sign-outs. */
  sessionRevoker?: SessionRevoker | null | undefined;
  /** The store reviewers' demo account, or null when REVIEW_ACCOUNT_USER_ID is not set. */
  review: ReviewAccount | null;
  /** Apple's token endpoints, or null when APPLE_SIGNIN_KEY_FILE is not set. */
  appleSignIn: AppleSignIn | null;
  /** Clerk's token endpoint, where a Mac's browser sign-in code is traded. */
  macSignIn: MacSignInExchange;
  /** The secret Clerk signs webhooks with, or null when CLERK_WEBHOOK_SECRET is not set. */
  webhookSecret: string | null;
  network: Network;
  push: Pick<PushSettings, "app" | "allowSandbox">;
  join: JoinSigner;
  /** Where hosts asking to sign in are. */
  places: Places;
  /** What the relay sends to ask whether a device may use it, or null when it is not set up. */
  relayAccessToken: string | null;
  /** Where stashed files are kept, or null when the stash is not set up. */
  stash: StashFiles | null;
  /** Where a share link's preview comes from, or null when the API does not run from a release. */
  previews: Previews | null;
  /** Batches shared-page view increments when wired by the server. */
  pageViews?: PageViewBatcher;
  /** The hosts connected for their webhooks, which hear at once of a request for them. */
  hookHosts: HookHosts;
  /** Which devices are connected to /v1/live now. */
  presence: Presence;
  /** Stateless OAuth broker for non-DCR Remote MCP providers. */
  oauthBroker: OauthBroker;
  /** GitHub App client for filing bug reports; null when SIKEMUX_BUG_BOT_* is unset. */
  bugBot: BugBot | null;
  /** Channel allowlist and rolling 24h cap for POST /v1/bug-reports. */
  bugReportGate: BugReportGate;
  /** Issues and verifies signed-out desktop bug report PoW challenges. */
  bugPow: PowManager;
  /** Verifies Cloudflare Turnstile tokens for web /bug reports; null when unset. */
  turnstile: TurnstileVerifier | null;
  /** Optional additive extension (e.g. commercial org/team/billing layer). */
  extension?: ServerExtension | undefined;
}

export function createApp(services: Services) {
  const {
    log,
    appOrigin,
    limiter,
    relayAccess,
    relayAccessToken,
    network,
    database,
    webhookSecret,
  } = services;
  const app = new Hono<Env>();
  const replayStore =
    services.replayStore ?? new SignatureReplayStore(database.db);

  const resolved: Services = services.authProvider
    ? {
        ...services,
        verifier: services.authProvider.verifier,
        macSignIn: services.authProvider.macSignIn,
        identityDirectory:
          services.identityDirectory !== undefined
            ? services.identityDirectory
            : services.authProvider.directory,
        sessionRevoker:
          services.sessionRevoker !== undefined
            ? services.sessionRevoker
            : services.authProvider.sessions,
      }
    : services;

  app.use(
    requestContext(
      log,
      services.trustedProxyHops ?? DEFAULT_TRUSTED_PROXY_HOPS,
      replayStore,
      services.extension,
      appOrigin,
    ),
  );
  app.route("/internal", relayAccessRoutes(relayAccess, relayAccessToken));
  // Senders such as GitHub post every account's webhooks from a few addresses, so each webhook
  // has its own limit instead of the address's.
  app.route("/v1/hooks", hookReceiveRoutes(resolved));
  services.extension?.registerPreLimitRoutes?.(app, resolved);
  app.use(limit<Env>(limiter, "address", 1800, clientAddress));
  app.route("/internal/shared-pages", previewRoutes(resolved));
  app.use(
    cors({
      origin: appOrigin,
      credentials: true,
      allowMethods: ["GET", "POST", "PUT", "PATCH", "DELETE"],
      // The web app sends Sentry's trace headers, so its requests and the API's spans join up.
      allowHeaders: [
        "authorization",
        "content-type",
        "if-match",
        "if-none-match",
        "range",
        "sentry-trace",
        "baggage",
        "x-page-proof",
        "x-request-passcode",
        "x-sikemux-auth",
        ...(services.extension?.extraCorsHeaders ?? []),
      ],
      exposeHeaders: [
        "accept-ranges",
        "content-length",
        "content-range",
        "etag",
        "retry-after",
        "x-request-id",
      ],
      maxAge: 600,
    }),
  );
  services.extension?.registerMiddleware?.(app, resolved);
  // The stash takes files, so it limits its own bodies.
  app.route("/v1/stash", stashRoutes(resolved));
  // A vault rotation carries every entry sealed again, so the vault limits its own bodies too.
  app.route("/v1/vault", vaultRoutes(resolved));
  // Cloud State carries wrapped keybags, epoch history blobs, and sealed deltas, so it limits its own bodies too.
  app.route("/v1/cloud-state", cloudStateRoutes(resolved));
  // Person-scoped E2EE ask envelopes carry ciphertext and per-device wrapped DEK slots, so ask-inbox limits its own bodies too.
  app.route("/v1/ask-inbox", askInboxRoutes(resolved));
  // Canonical E2EE Work Ledger carries ScopeEpoch-sealed item snapshots and events, so work-ledger limits its own bodies too.
  app.route("/v1/work-ledger", workLedgerRoutes(resolved));
  // A push carries many sealed documents and a mod's files are uploaded, so mods limit their own bodies too.
  app.route("/v1/mods", modRoutes(resolved));
  // A shared page is uploaded whole, so pages limit their own bodies too.
  app.route("/v1/pages", pageRoutes(resolved));
  // External magic approval links accept scoped file uploads, so requests limit their own bodies too.
  app.route("/v1/requests", externalRequestRoutes(resolved));
  services.extension?.registerRawBodyRoutes?.(app, resolved);
  app.use(limitBody());

  app.route("/v1/health", healthRoutes(database));
  app.route("/v1/network", networkRoutes(network, limiter));
  const discoveryConfig = async () => {
    const raw = services.authProvider
      ? await services.authProvider.discoveryConfig()
      : defaultClerkDiscoveryConfig(appOrigin, services.apiOrigin, {
          network,
        });
    return {
      schemaVersion: 1,
      authMode: raw.authMode ?? raw.provider,
      ...raw,
      ...(raw.joinPublicKey === undefined && services.join.publicKey
        ? { joinPublicKey: services.join.publicKey }
        : {}),
      ...(raw.joinKeyId === undefined && services.join.keyId
        ? { joinKeyId: services.join.keyId }
        : {}),
      network: raw.network ?? network,
    };
  };
  app.get(
    "/v1/auth/config",
    limit<Env>(limiter, "auth-config", 60, clientAddress),
    etag(),
    async (c) => {
      c.header("cache-control", "public, max-age=300");
      return c.json(await discoveryConfig());
    },
  );
  app.route("/v1/devices", deviceRoutes(resolved));
  app.route("/v1/host-sign-ins", hostSignInRoutes(resolved));
  app.route("/v1/mac-sign-ins", macSignInRoutes(resolved));
  app.route("/v1/review-sign-in", reviewSignInRoutes(resolved));
  app.route("/v1/account/profile", profileRoutes(resolved));
  app.route("/v1/account/followed-releases", followedRoutes(resolved));
  services.extension?.registerRoutes?.(app, resolved);
  app.route("/v1/account", accountRoutes(resolved));
  if ((services.authProvider?.kind ?? "clerk") === "clerk") {
    app.route(
      "/v1/webhooks",
      clerkWebhookRoutes(
        database,
        webhookSecret,
        services.clerk,
        services.review,
        services.stash,
        services.extension,
      ),
    );
  }
  app.route("/v1/hooks", hookRoutes(resolved));
  app.route("/v1/triggers", triggerRoutes(resolved));
  app.route("/v1/bug-reports", bugReportRoutes(resolved));
  app.route("/v1/oauth/broker", oauthBrokerRoutes(resolved));
  app.route("/updates", updateRoutes(limiter));

  app.notFound((c) =>
    errorResponse(
      c,
      404,
      "not_found",
      `No route matches ${c.req.method} ${c.req.path}.`,
    ),
  );
  app.onError((error, c) => {
    if (error instanceof ApiFailure) {
      if (error.retryAfterSeconds !== undefined)
        c.header("retry-after", String(error.retryAfterSeconds));
      return errorResponse(
        c,
        error.status,
        error.code,
        error.message,
        error.extras,
      );
    }
    c.get("log").error({ err: error }, "a request failed");
    return errorResponse(c, 500, "internal", "Something failed on the server.");
  });

  return app;
}
