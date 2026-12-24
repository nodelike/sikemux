import type { Services } from "../app.ts";
import type {
  Account,
  AccountDeletion,
  SignInsTidied,
} from "@sikemux/protocol";
import { Hono } from "hono";

import type { AuthEnv } from "../auth.ts";
import { isWeb, requireIdentity, requireRecentSignIn } from "../auth.ts";
import { notFound, readBody, readOptionalBody } from "../http.ts";
import { perUser } from "../limits.ts";
import { revokeAppleSignIn } from "./apple.ts";
import {
  deleteInClerk,
  markDeleted,
  PURGE_AFTER_DAYS,
  restoreAccount,
} from "./deletion.ts";
import { takeRemovals } from "./sign-ins.ts";
import { isStaff } from "./staff.ts";

export function accountRoutes({
  database: { db },
  verifier,
  limiter,
  clerk,
  authProvider,
  identityDirectory,
  sessionRevoker,
  appleSignIn: apple,
  push: { app },
  stash,
  extension,
}: Pick<
  Services,
  | "database"
  | "verifier"
  | "limiter"
  | "clerk"
  | "authProvider"
  | "identityDirectory"
  | "sessionRevoker"
  | "appleSignIn"
  | "push"
  | "stash"
  | "extension"
>) {
  const directory = identityDirectory ?? authProvider?.directory ?? clerk;
  const sessions = sessionRevoker ?? authProvider?.sessions ?? clerk;
  const planOfUser = (userId: string) =>
    extension?.accountPlan
      ? extension.accountPlan(db, userId)
      : Promise.resolve("free" as const);
  const teamOfUser = (userId: string) =>
    extension?.accountTeamAccess
      ? extension.accountTeamAccess(db, userId)
      : Promise.resolve("shut" as const);

  return new Hono<AuthEnv>()
    .use(requireIdentity(verifier, db, { allowDeleted: true }))
    .get("/", async (c) => {
      const { userId } = c.get("identity");
      const user = await db
        .selectFrom("users")
        .select(["deleted_at", "purge_after", "staff"])
        .where("id", "=", userId)
        .executeTakeFirst();
      const [plan, team] = await Promise.all([
        planOfUser(userId),
        teamOfUser(userId),
      ]);
      const body: Account =
        user?.deleted_at && user.purge_after
          ? {
              status: "deleting",
              deletesAt: user.purge_after.toISOString(),
              restorableDays: PURGE_AFTER_DAYS,
              staff: user.staff,
              plan,
              team,
            }
          : {
              status: "active",
              restorableDays: PURGE_AFTER_DAYS,
              staff: user?.staff ?? false,
              plan,
              team,
            };
      return c.json(body);
    })
    .post("/restore", perUser(limiter, "restore-account", 10), async (c) => {
      const identity = c.get("identity");
      if (!(await restoreAccount(db, identity.userId, extension)))
        throw notFound(
          "The account is already deleted and can no longer be restored.",
        );
      c.get("log").info("restored an account");
      await extension?.onAfterRestoreAccount?.(
        db,
        c.get("log"),
        identity.userId,
      );
      const body: Account = {
        status: "active",
        restorableDays: PURGE_AFTER_DAYS,
        staff: await isStaff(db, identity.userId),
        plan: await planOfUser(identity.userId),
        team: await teamOfUser(identity.userId),
      };
      return c.json(body);
    })
    .post(
      "/sign-ins/check",
      perUser(limiter, "check-sign-in", 10),
      async (c) => {
        await readBody(c, "SignInAddressCheck");
        return c.body(null, 204);
      },
    )
    .post(
      "/sign-ins/tidy",
      perUser(limiter, "tidy-sign-ins", 30),
      async (c) => {
        const { userId } = c.get("identity");
        const body: SignInsTidied = { removed: await takeRemovals(db, userId) };
        return c.json(body);
      },
    )
    .delete(
      "/",
      perUser(limiter, "delete-account", 10),
      requireRecentSignIn(),
      async (c) => {
        const identity = c.get("identity");
        const request = await readOptionalBody(c, "AccountDeletionRequest");
        const deletion = await markDeleted(
          db,
          {
            userId: identity.userId,
            actor: `user:${identity.userId}`,
            via: isWeb(identity) ? "web" : "phone",
            deletedInClerk: false,
          },
          stash,
          extension,
        );
        const log = c.get("log");
        log.info({ at: deletion.requestedAt }, "deleted an account");
        await extension?.onAfterDeleteAccount?.(db, log, identity.userId);
        let deletedAtProvider = deletion.deletedInClerk;
        if (authProvider?.kind === "oidc") {
          if (sessions) {
            if ("revokeAllBefore" in sessions && sessions.revokeAllBefore) {
              await sessions
                .revokeAllBefore(identity.userId, new Date(), null)
                .catch((error: unknown) =>
                  log.warn(
                    { err: error },
                    "could not revoke sessions for deleted OIDC account",
                  ),
                );
            } else {
              await sessions
                .sessions(identity.userId)
                .then((list) =>
                  Promise.all(
                    list
                      .filter((each) => each.live)
                      .map((each) => sessions.revokeSession(each.id)),
                  ),
                )
                .catch((error: unknown) =>
                  log.warn(
                    { err: error },
                    "could not revoke sessions for deleted OIDC account",
                  ),
                );
            }
          }
          if (!deletedAtProvider && directory) {
            deletedAtProvider = await deleteInClerk(
              db,
              directory,
              log,
              identity.userId,
            );
          }
        }
        await revokeAppleSignIn(db, apple, clerk, log, {
          userId: identity.userId,
          code: request?.appleAuthorizationCode,
          app,
        });
        const body: AccountDeletion = {
          status: deletedAtProvider ? "deleted" : "deleting",
          requestedAt: deletion.requestedAt.toISOString(),
          deletesAt: deletion.deletesAt.toISOString(),
        };
        return c.json(body, 202);
      },
    );
}
