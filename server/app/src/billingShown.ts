import { ApiProblem } from "./shared/account/api";
import { useEffect, useState } from "react";

import { useAuthConfig } from "./auth/context.tsx";
import { useClient } from "./client.ts";

const keptKey = (userId: string) => `sikemux.billing:${userId}`;

function kept(userId: string): true | undefined {
  try {
    return localStorage.getItem(keptKey(userId)) ? true : undefined;
  } catch {
    return undefined;
  }
}

function keep(userId: string, shown: boolean) {
  try {
    if (shown) localStorage.setItem(keptKey(userId), "shown");
    else localStorage.removeItem(keptKey(userId));
  } catch {
    // A browser that keeps nothing only loses the head start.
  }
}

/** Whether billing answers this account: it does for staff, and for everyone once it is live. The last answer in this browser stands until the API gives a new one, so the page list doesn't jump. */
export function useBillingShown(
  userId: string | null,
  ready: boolean,
  version: number,
): boolean | undefined {
  const selfHosted = useAuthConfig().provider === "oidc";
  const client = useClient();
  const [answer, setAnswer] = useState<{ userId: string; shown: boolean }>();
  useEffect(() => {
    if (selfHosted || !userId || !ready) return;
    let current = true;
    const settle = (shown: boolean) => {
      if (!current) return;
      setAnswer({ userId, shown });
      keep(userId, shown);
    };
    void client("see your plan")
      .then((routes) => routes.getBilling())
      .then(
        () => settle(true),
        (error: unknown) => {
          if (error instanceof ApiProblem && error.status === 404)
            settle(false);
          else if (current)
            setAnswer((last) =>
              last?.userId === userId
                ? last
                : { userId, shown: kept(userId) ?? false },
            );
        },
      );
    return () => {
      current = false;
    };
  }, [selfHosted, userId, ready, client, version]);
  if (selfHosted) return false;
  if (!userId) return undefined;
  return answer?.userId === userId ? answer.shown : kept(userId);
}
