import { mkdirSync } from "node:fs";
import { serve } from "@hono/node-server";
import type { Server } from "node:http";
import type { Duplex } from "node:stream";

import { appleSignIn } from "./account/apple.ts";
import { CLERK_API, clerkBackend, type ClerkBackend } from "./account/clerk.ts";
import { ReviewAccount } from "./account/review-sign-in.ts";
import { createClerkAuthProvider, type AuthProvider } from "./auth-provider.ts";
import { GitHubBugBot } from "./bugs/githubApp.ts";
import {
  cloudflareTurnstileVerifier,
  createPowManager,
} from "./bugs/routes.ts";
import { createApp } from "./app.ts";
import {
  attachStandingCache,
  purgeTakenSignatures,
  StandingCache,
} from "./auth.ts";
import { sweepAskInbox } from "./ask-inbox/sweeper.ts";
import { sweepCloudState } from "./cloud-state/objects.ts";
import type { Config } from "./config.ts";
import { openDatabase } from "./db.ts";
import { notifyAccount } from "./events/log.ts";
import type { ServerExtension } from "./extension.ts";
import { RateLimiter } from "./limits.ts";
import { HookHosts } from "./hooks/hosts.ts";
import { attachHooks } from "./hooks/server.ts";
import { type Hub, Presence } from "./live/hub.ts";
import { attachLive } from "./live/server.ts";
import { createOauthBroker } from "./oauth-broker/providers.ts";
import { openPreviews } from "./pages/preview/previews.ts";
import { PageViewBatcher } from "./pages/store.ts";
import { NO_PLACES, openPlaces } from "./places.ts";
import type { Logger } from "./log.ts";
import { ApnsProvider } from "./push/apns.ts";
import { FcmProvider } from "./push/fcm.ts";
import { Pusher } from "./push/send.ts";
import { RelayAccess } from "./relay/access.ts";
import { attachShares } from "./share/server.ts";
import { StashFiles } from "./stash/files.ts";
import { createR2Client } from "./storage/r2.ts";
import {
  dispatchDuePushReminders,
  purgePushReminders,
} from "./triggers/reminders.ts";
import {
  purgeTriggerDeliveries,
  reclaimExpiredTriggerLeases,
  tickScopeTriggers,
} from "./triggers/ticker.ts";

/** How long a stop waits for requests in flight before closing them anyway. */
const DRAIN_MS = 25_000;
/** How long a stop waits for sockets to answer its goodbye before dropping the ones that haven't. */
const GOODBYE_MS = 1_000;
const SWEEP_MS = 60_000;
const TRIGGER_TICK_MS = 5_000;
const REMINDER_TICK_MS = 5_000;

export async function startServer(
  config: Config,
  log: Logger,
  extension?: ServerExtension,
) {
  const database = openDatabase(config.databaseUrl, log);
  const standing = new StandingCache();
  attachStandingCache(database.db, standing);
  const liveHub: { current?: Hub } = {};
  const notifyAccountChange = async (userId: string) => {
    standing.changed(userId);
    liveHub.current?.notifyAccount(userId);
    await notifyAccount(database.db, userId);
  };
  await extension?.onStart?.(database, log);

  const limiter = new RateLimiter();
  let clerk: ClerkBackend | null = null;
  let review: ReviewAccount | null = null;
  let authProvider: AuthProvider;

  if (config.authProvider === "oidc") {
    if (!extension?.createAuthProvider) {
      throw new Error(
        "The API cannot start: AUTH_PROVIDER=oidc requires a ServerExtension providing createAuthProvider (e.g. sikemux-ee).",
      );
    }
    authProvider = await extension.createAuthProvider({
      config,
      db: database.db,
      log,
      standingCache: standing,
      notifyAccount: notifyAccountChange,
    });
  } else {
    clerk = config.clerkSecretKey
      ? clerkBackend(config.clerkSecretKey, fetch, config.clerkApi ?? CLERK_API)
      : null;
    if (!clerk)
      log.warn(
        "CLERK_SECRET_KEY is not set: deleted accounts and removed phones' sessions wait to be deleted in Clerk",
      );
    review =
      config.reviewAccountUserId && clerk
        ? new ReviewAccount(config.reviewAccountUserId)
        : null;
    if (review && clerk) {
      review.keepLoading(clerk, log);
      log.info(
        "the store reviewers' demo account signs in without an emailed code",
      );
    }
    if (!config.clerkWebhookSecret)
      log.warn("CLERK_WEBHOOK_SECRET is not set: Clerk's webhooks are refused");
    if (
      !extension?.createAuthProvider &&
      (!config.clerkIssuer || !config.macClientId)
    ) {
      throw new Error(
        "The API cannot start: CLERK_ISSUER and CLERK_MAC_CLIENT_ID are required when AUTH_PROVIDER=clerk.",
      );
    }
    authProvider = extension?.createAuthProvider
      ? await extension.createAuthProvider({
          config,
          db: database.db,
          log,
          standingCache: standing,
          notifyAccount: notifyAccountChange,
        })
      : createClerkAuthProvider({
          serverName: config.serverName,
          iconUrl: config.serverIconUrl,
          apiOrigin: config.apiOrigin,
          appOrigin: config.appOrigin,
          issuer: config.clerkIssuer ?? "",
          macClientId: config.macClientId ?? "",
          publishableKey: config.clerkPublishableKey,
          network: config.network,
          clerk,
          log,
        });
  }

  const { verifier, macSignIn } = authProvider;
  const apple = config.appleSignIn ? appleSignIn(config.appleSignIn) : null;
  if (apple)
    log.info(
      { keyId: config.appleSignIn?.keyId },
      "revoking Sign in with Apple when accounts are deleted",
    );
  else
    log.warn(
      "APPLE_SIGNIN_KEY_FILE is not set: deleting an account cannot revoke Sign in with Apple",
    );
  const fcm = config.push.fcm ? new FcmProvider(config.push.fcm) : null;
  if (fcm)
    log.info(
      { project: config.push.fcm?.projectId, app: config.push.app },
      "pushing to Android through FCM",
    );
  else
    log.warn(
      "FCM_SERVICE_ACCOUNT_FILE is not set: pushes to Android phones answer not_set_up",
    );
  const apns = config.push.apns
    ? new ApnsProvider(config.push.apns, { topic: config.push.apns.topic })
    : null;
  if (apns)
    log.info(
      { keyId: config.push.apns?.keyId, topic: config.push.apns?.topic },
      "pushing to iOS through APNs",
    );
  else
    log.warn("APNS_KEY_FILE is not set: pushes to iPhones answer not_set_up");
  log.info(
    {
      keyId: config.join.keyId,
      publicKey: config.join.publicKey,
      file: config.join.file,
      created: config.join.created,
    },
    "signing join tickets",
  );
  const pusher = new Pusher({
    db: database.db,
    log,
    limiter,
    providers: {
      ...(fcm ? { fcm } : {}),
      ...(apns ? { apns } : {}),
    },
  });
  const places = config.placesDir
    ? openPlaces(config.placesDir, log)
    : NO_PLACES;
  if (!config.placesDir)
    log.warn(
      "GEOIP_DIR is not set: a host asking to sign in shows no country or network",
    );
  if (!config.relayAccessToken)
    log.warn(
      "RELAY_ACCESS_TOKEN is not set: the relay is refused every device it asks about",
    );
  const r2 = config.r2
    ? await createR2Client(config.r2, {
        required: config.featureStash,
        onWarn: (message) => log.warn(message),
      })
    : null;
  if (r2)
    log.info(
      {
        bucket: r2.bucket,
        region: r2.region,
        publicOrigin: r2.publicOrigin,
        directBrowserReads: r2.directBrowserReads,
        kms: r2.kmsKeyId !== null,
      },
      "storing large blobs and update assets in S3-compatible object storage",
    );
  if (config.stash?.dir)
    mkdirSync(config.stash.dir, { recursive: true, mode: 0o700 });
  if (!config.featureStash)
    log.info("FEATURE_STASH is off: stash routes answer unavailable");
  else if (!config.stash)
    log.warn(
      "STASH_DIR (or R2_*) and STASH_KEY are not set: the stash answers unavailable",
    );
  const stash =
    config.stash || r2
      ? new StashFiles({
          dir: config.stash?.dir ?? null,
          key: config.stash?.key ?? null,
          r2,
        })
      : null;
  if (!config.stashPreviewEnabled)
    log.info("STASH_PREVIEW_ENABLED is off: stash link previews are disabled");
  if (!config.featureHooks)
    log.info(
      "FEATURE_HOOKS is off: webhook routes and /v1/hooks/live are disabled",
    );
  if (!config.pagePreviewEnabled)
    log.info(
      "PAGE_PREVIEW_ENABLED is off: shared page titles and preview metadata are suppressed",
    );
  const configuredBrokerProviders = Object.keys(config.oauthBroker);
  if (configuredBrokerProviders.length > 0)
    log.info(
      { providers: configuredBrokerProviders },
      "stateless Remote MCP OAuth broker configured",
    );
  const oauthBroker = createOauthBroker(
    config.oauthBroker,
    config.apiOrigin,
    fetch,
    Date.now,
    { db: database.db },
  );
  const bugBot = config.bugBot ? new GitHubBugBot(config.bugBot) : null;
  if (bugBot && config.bugBot)
    log.info(
      {
        appId: config.bugBot.appId,
        repo: `${config.bugBot.owner}/${config.bugBot.repo}`,
        channels: [...config.bugReportGate.channels],
        dailyCap: config.bugReportGate.dailyCap,
      },
      "filing in-app bug reports through GitHub App",
    );
  else
    log.warn(
      "SIKEMUX_BUG_BOT_* is not set: POST /v1/bug-reports answers unavailable",
    );
  const bugPow = createPowManager({ secret: config.bugPowSecret });
  const turnstile = config.turnstileSecretKey
    ? cloudflareTurnstileVerifier(config.turnstileSecretKey)
    : null;
  if (!turnstile)
    log.warn(
      "TURNSTILE_SECRET_KEY is not set: web Turnstile bug reports answer unavailable",
    );
  const pageViews = new PageViewBatcher(database.db, log);
  const relayAccess = new RelayAccess(database.db, Date.now, extension);
  const hookHosts = new HookHosts();
  const presence = config.presenceLiveOnly
    ? new Presence({ reconnectMs: 0, seenMs: 0 })
    : new Presence();
  const app = createApp({
    database,
    log,
    appOrigin: config.appOrigin,
    apiOrigin: config.apiOrigin,
    verifier,
    oauthBroker,
    bugBot,
    bugReportGate: config.bugReportGate,
    bugPow,
    turnstile,
    limiter,
    trustedProxyHops: config.trustedProxyHops,
    stashPreviewEnabled: config.stashPreviewEnabled,
    featureStash: config.featureStash,
    featureHooks: config.featureHooks,
    pagePreviewEnabled: config.pagePreviewEnabled,
    relayAccess,
    clerk,
    authProvider,
    identityDirectory: authProvider.directory,
    sessionRevoker: authProvider.sessions,
    review,
    appleSignIn: apple,
    macSignIn,
    webhookSecret: config.clerkWebhookSecret,
    network: config.network,
    push: config.push,
    join: config.join,
    places,
    relayAccessToken: config.relayAccessToken,
    stash,
    previews: openPreviews(log),
    pageViews,
    hookHosts,
    presence,
    extension,
  });
  const server = serve(
    { fetch: app.fetch, hostname: config.host, port: config.port },
    (address) =>
      log.info({ host: address.address, port: address.port }, "listening"),
  ) as Server;
  const shares = attachShares(server, {
    database,
    verifier,
    limiter,
    trustedProxyHops: config.trustedProxyHops,
    log,
    appOrigin: config.appOrigin,
    extension,
  });

  const hooks = config.featureHooks
    ? attachHooks(server, {
        database,
        verifier,
        limiter,
        trustedProxyHops: config.trustedProxyHops,
        log,
        hosts: hookHosts,
        extension,
      })
    : null;

  const live = attachLive(server, {
    database,
    databaseUrl: config.databaseUrl,
    verifier,
    limiter,
    trustedProxyHops: config.trustedProxyHops,
    log,
    appOrigin: config.appOrigin,
    pusher,
    presence,
    watchers: [shares, relayAccess, ...(hooks ? [hooks] : []), standing],
    extension,
  });
  liveHub.current = live.hub;
  let sweeping = false;
  const sweep = setInterval(() => {
    if (sweeping) return;
    sweeping = true;
    Promise.all([
      authProvider
        .sweep?.(database.db)
        .catch((error: unknown) =>
          log.error({ err: error }, "auth provider background sweep failed"),
        ),
      extension
        ?.onSweep?.(database, log)
        .catch((error: unknown) =>
          log.error({ err: error }, "extension background sweep failed"),
        ),
      purgeTakenSignatures(database.db, log).catch((error: unknown) =>
        log.error({ err: error }, "purging expired auth signatures failed"),
      ),
      ...(r2?.hasDynamicCredentials
        ? [
            r2
              .refreshCredentials(false)
              .catch((error: unknown) =>
                log.error(
                  { err: error },
                  "proactive S3 IAM credential refresh failed",
                ),
              ),
          ]
        : []),
      sweepCloudState(database.db, r2, log).catch((error: unknown) =>
        log.error({ err: error }, "cloud state background sweep failed"),
      ),
      sweepAskInbox(database.db, log, { presence }).catch((error: unknown) =>
        log.error({ err: error }, "ask inbox background sweep failed"),
      ),
      purgeTriggerDeliveries(database.db, log).catch((error: unknown) =>
        log.error({ err: error }, "purging expired trigger deliveries failed"),
      ),
      purgePushReminders(database.db, log).catch((error: unknown) =>
        log.error({ err: error }, "purging expired push reminders failed"),
      ),
    ]).finally(() => {
      sweeping = false;
    });
  }, SWEEP_MS);

  let tickingTriggers = false;
  const triggerTick = setInterval(() => {
    if (tickingTriggers) return;
    tickingTriggers = true;
    Promise.all([
      tickScopeTriggers(database.db, hookHosts, log).catch((error: unknown) =>
        log.error({ err: error }, "scope trigger ticker failed"),
      ),
      reclaimExpiredTriggerLeases(database.db, hookHosts, log).catch(
        (error: unknown) =>
          log.error({ err: error }, "reclaiming expired trigger leases failed"),
      ),
    ]).finally(() => {
      tickingTriggers = false;
    });
  }, TRIGGER_TICK_MS);

  let dispatchingReminders = false;
  const reminderTick = setInterval(() => {
    if (dispatchingReminders) return;
    dispatchingReminders = true;
    dispatchDuePushReminders(database.db, pusher, log)
      .catch((error: unknown) =>
        log.error({ err: error }, "push reminder dispatcher failed"),
      )
      .finally(() => {
        dispatchingReminders = false;
      });
  }, REMINDER_TICK_MS);

  const upgraded = new Set<Duplex>();
  server.on("upgrade", (_request: unknown, socket: Duplex) => {
    upgraded.add(socket);
    socket.once("close", () => upgraded.delete(socket));
  });

  let stopping = false;
  const stop = (signal: NodeJS.Signals) => {
    if (stopping) return;
    stopping = true;
    log.info({ signal }, "stopping");
    clearInterval(sweep);
    clearInterval(triggerTick);
    clearInterval(reminderTick);
    const force = setTimeout(() => server.closeAllConnections(), DRAIN_MS);
    force.unref();
    const liveStopped = Promise.race([
      Promise.all([
        live.stop(),
        shares.stop(),
        ...(hooks ? [hooks.stop()] : []),
      ]),
      new Promise((resolve) => setTimeout(resolve, GOODBYE_MS)),
    ])
      .catch((error: unknown) =>
        log.error({ err: error }, "closing live connections failed"),
      )
      .then(() => {
        for (const socket of upgraded) socket.destroy();
      });
    server.close(() => {
      clearTimeout(force);
      liveStopped
        .then(() =>
          Promise.allSettled([live.flush(), pusher.stop(), pageViews.stop()]),
        )
        .then(() => database.close())
        .then(
          () => {
            log.info("stopped");
            process.exit(0);
          },
          (error: unknown) => {
            log.error({ err: error }, "closing the database failed");
            process.exit(1);
          },
        );
    });
    server.closeIdleConnections();
  };
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}
