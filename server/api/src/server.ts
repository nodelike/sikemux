import { resolveTxt } from "node:dns/promises";
import { mkdirSync } from "node:fs";
import { serve } from "@hono/node-server";
import type { Server } from "node:http";
import type { Duplex } from "node:stream";

import { appleSignIn } from "./account/apple.ts";
import { clerkMacSignIn } from "./devices/mac-sign-in.ts";
import { workGoogle } from "./account/work-google.ts";
import { clerkBackend } from "./account/clerk.ts";
import { sweepClerk } from "./account/clerk-sweeper.ts";
import { ReviewAccount } from "./account/review-sign-in.ts";
import { makeDueCalls } from "./billing/calls.ts";
import { sweepDeletedBilling } from "./billing/deleted.ts";
import { PaddleProvider } from "./billing/paddle.ts";
import { PaddleApi } from "./billing/paddle-api.ts";
import { endSandboxPlans } from "./billing/sandbox.ts";
import { GitHubBugBot } from "./bugs/githubApp.ts";
import {
  cloudflareTurnstileVerifier,
  createPowManager,
} from "./bugs/routes.ts";
import { createApp } from "./app.ts";
import {
  attachStandingCache,
  clerkVerifier,
  purgeTakenSignatures,
  StandingCache,
} from "./auth.ts";
import type { Config } from "./config.ts";
import { openDatabase } from "./db.ts";
import { RateLimiter } from "./limits.ts";
import { HookHosts } from "./hooks/hosts.ts";
import { attachHooks } from "./hooks/server.ts";
import { Presence } from "./live/hub.ts";
import { attachLive } from "./live/server.ts";
import { createOauthBroker } from "./oauth-broker/providers.ts";
import { openPreviews } from "./pages/preview/previews.ts";
import { PageViewBatcher } from "./pages/store.ts";
import { resendInviteMailer } from "./orgs/mail.ts";
import { NO_PLACES, openPlaces } from "./places.ts";
import type { Logger } from "./log.ts";
import { ApnsProvider } from "./push/apns.ts";
import { FcmProvider } from "./push/fcm.ts";
import { Pusher } from "./push/send.ts";
import { RelayAccess } from "./relay/access.ts";
import { attachShares } from "./share/server.ts";
import { StashFiles } from "./stash/files.ts";
import { R2Client } from "./storage/r2.ts";
import { StandInProvider } from "./billing/stand-in.ts";

/** How long a stop waits for requests in flight before closing them anyway. */
const DRAIN_MS = 25_000;
/** How long a stop waits for sockets to answer its goodbye before dropping the ones that haven't. */
const GOODBYE_MS = 1_000;
const SWEEP_MS = 60_000;

export async function startServer(config: Config, log: Logger) {
  const database = openDatabase(config.databaseUrl, log);
  const verifier = clerkVerifier({
    issuer: config.clerkIssuer,
    macClientId: config.macClientId,
    authorizedParties: [config.appOrigin],
  });
  const limiter = new RateLimiter();
  const clerk = config.clerkSecretKey
    ? clerkBackend(config.clerkSecretKey, fetch, config.clerkApi)
    : null;
  if (!clerk)
    log.warn(
      "CLERK_SECRET_KEY is not set: deleted accounts and removed phones' sessions wait to be deleted in Clerk",
    );
  const review =
    config.reviewAccountUserId && clerk
      ? new ReviewAccount(config.reviewAccountUserId)
      : null;
  if (review && clerk) {
    review.keepLoading(clerk, log);
    log.info(
      "the store reviewers' demo account signs in without an emailed code",
    );
  }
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
  if (!config.clerkWebhookSecret)
    log.warn("CLERK_WEBHOOK_SECRET is not set: Clerk's webhooks are refused");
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
  const r2 = config.r2 ? new R2Client(config.r2) : null;
  if (r2)
    log.info(
      { bucket: r2.bucket, region: r2.region, publicOrigin: r2.publicOrigin },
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
  const inviteMail = config.resend ? resendInviteMailer(config.resend) : null;
  if (!inviteMail)
    log.warn("RESEND_API_KEY is not set: email org invites answer unavailable");
  const configuredBrokerProviders = Object.keys(config.oauthBroker);
  if (configuredBrokerProviders.length > 0)
    log.info(
      { providers: configuredBrokerProviders },
      "stateless Remote MCP OAuth broker configured",
    );
  const oauthBroker = createOauthBroker(config.oauthBroker, config.apiOrigin);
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
  const standing = new StandingCache();
  attachStandingCache(database.db, standing);
  const pageViews = new PageViewBatcher(database.db, log);
  const relayAccess = new RelayAccess(database.db);
  const hookHosts = new HookHosts();
  const presence = config.presenceLiveOnly
    ? new Presence({ reconnectMs: 0, seenMs: 0 })
    : new Presence();
  const billing = config.billing;
  const provider =
    billing.provider === "stand-in"
      ? new StandInProvider(config.apiOrigin)
      : billing.provider === "paddle"
        ? new PaddleProvider({
            api: new PaddleApi(billing.paddleKey, log),
            apiOrigin: config.apiOrigin,
            log,
          })
        : null;
  if (provider instanceof PaddleProvider)
    log.info(
      { sandbox: provider.sandbox },
      provider.sandbox
        ? "billing goes through Paddle's sandbox"
        : "billing goes through Paddle's live account",
    );
  if (provider instanceof PaddleProvider && !provider.sandbox)
    await endSandboxPlans(database.db, log);
  const app = createApp({
    database,
    log,
    appOrigin: config.appOrigin,
    apiOrigin: config.apiOrigin,
    verifier,
    addressProofKey: config.addressProofKey,
    workGoogle: config.workGoogle ? workGoogle(config.workGoogle) : null,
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
    review,
    appleSignIn: apple,
    macSignIn: clerkMacSignIn(config.clerkIssuer, config.macClientId),
    webhookSecret: config.clerkWebhookSecret,
    network: config.network,
    push: config.push,
    join: config.join,
    places,
    relayAccessToken: config.relayAccessToken,
    stash: config.stash ? new StashFiles({ ...config.stash, r2 }) : null,
    previews: openPreviews(log),
    pageViews,
    hookHosts,
    presence,
    txtRecords: async (name) =>
      (await resolveTxt(name)).map((chunks) => chunks.join("")),
    inviteMail,
    billing: { provider, live: config.billing.live },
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
  });

  const hooks = config.featureHooks
    ? attachHooks(server, {
        database,
        verifier,
        limiter,
        trustedProxyHops: config.trustedProxyHops,
        log,
        hosts: hookHosts,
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
  });
  let sweeping = false;
  const sweep = setInterval(() => {
    if (sweeping) return;
    sweeping = true;
    Promise.all([
      clerk &&
        sweepClerk(database.db, clerk, config.addressProofKey, log).catch(
          (error: unknown) =>
            log.error({ err: error }, "retrying calls to Clerk failed"),
        ),
      provider &&
        makeDueCalls(database.db, provider, log).catch((error: unknown) =>
          log.error(
            { err: error },
            "making the calls billing owes the payment provider failed",
          ),
        ),
      sweepDeletedBilling(database.db, provider, log).catch((error: unknown) =>
        log.error(
          { err: error },
          "ending deleted accounts' billing with the payment provider failed",
        ),
      ),
      purgeTakenSignatures(database.db, log).catch((error: unknown) =>
        log.error({ err: error }, "purging expired auth signatures failed"),
      ),
    ]).finally(() => {
      sweeping = false;
    });
  }, SWEEP_MS);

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
