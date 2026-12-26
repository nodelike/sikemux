import { ApiProblem } from "./shared/account/api";
import { useEffect, useState } from "react";

import { useClient } from "./client.ts";

const KEPT_KEY = "sikemux.billing";

/** Whether billing answers this account: it does for staff, and for everyone once it is live. The last answer in this browser stands until the API gives a new one, so the page list doesn't jump. */
export function useBillingShown(
  ready: boolean,
  version: number,
): boolean | undefined {
  const client = useClient();
  const [shown, setShown] = useState<boolean | undefined>(() =>
    localStorage.getItem(KEPT_KEY) ? true : undefined,
  );
  useEffect(() => {
    if (!ready) return;
    let current = true;
    void client("see your plan")
      .then((routes) => routes.getBilling())
      .then(
        () => current && setShown(true),
        (error: unknown) =>
          current &&
          setShown((last) =>
            error instanceof ApiProblem && error.status === 404
              ? false
              : (last ?? false),
          ),
      );
    return () => {
      current = false;
    };
  }, [ready, client, version]);
  useEffect(() => {
    if (shown) localStorage.setItem(KEPT_KEY, "shown");
    else if (shown === false) localStorage.removeItem(KEPT_KEY);
  }, [shown]);
  return shown;
}
