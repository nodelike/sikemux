import type { Services } from "../app.ts";
import type { AccountProfile } from "@sikemux/protocol";
import { Hono } from "hono";

import { requireIdentity, type AuthEnv } from "../auth.ts";
import { ApiFailure } from "../http.ts";
import { perUser } from "../limits.ts";
import { isStaff } from "./staff.ts";

/** GET /v1/account/profile: who a host belongs to, for the host to show, read from the active identity directory. */
export function profileRoutes({
  database: { db },
  verifier,
  limiter,
  clerk,
  identityDirectory,
}: Pick<
  Services,
  "database" | "verifier" | "limiter" | "clerk" | "identityDirectory"
>) {
  const directory = identityDirectory ?? clerk;
  return new Hono<AuthEnv>().get(
    "/",
    requireIdentity(verifier, db, { accept: ["host"] }),
    perUser(limiter, "profile", 10),
    async (c) => {
      if (!directory)
        throw new ApiFailure(
          503,
          "unavailable",
          "The account's profile cannot be read right now.",
        );
      const { userId } = c.get("identity");
      const [profile, staff] = await Promise.all([
        directory.profile(userId),
        isStaff(db, userId),
      ]);
      const body: AccountProfile = {
        name: profile?.name ?? null,
        email: profile?.email ?? null,
        imageUrl: profile?.imageUrl ?? null,
        staff,
      };
      return c.json(body);
    },
  );
}
