import { useCallback, type ReactNode } from "react";

import { errorCode } from "./shared/account/account";
import { useAppAuth, type ReverificationLevel } from "./auth/context.tsx";

type ReverifyMarker = {
  readonly clerk_error: {
    readonly reason: "reverification-error";
    readonly metadata?: {
      readonly reverification?: {
        readonly level?: ReverificationLevel;
      };
    };
  };
};

type UnwrapReverify<R> = Exclude<Awaited<R>, ReverifyMarker>;

function isReverifyMarker(value: unknown): value is ReverifyMarker {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as { clerk_error?: { reason?: unknown } };
  return candidate.clerk_error?.reason === "reverification-error";
}

/**
 * Runs an action that may require a recent sign-in. Works uniformly across Clerk (in-place
 * verification dialog) and Direct OIDC (step-up `prompt=login` redirect dialog), without
 * importing `@clerk/react` in OIDC builds.
 */
export function useReverified<Args extends unknown[], Result>(
  fetcher: (...args: Args) => Promise<Result>,
): {
  run: (...args: Args) => Promise<UnwrapReverify<Result>>;
  confirm: ReactNode;
} {
  const { requestReverification } = useAppAuth();

  const run = useCallback(
    async (...args: Args): Promise<UnwrapReverify<Result>> => {
      try {
        const result = await fetcher(...args);
        if (isReverifyMarker(result)) {
          await requestReverification(
            result.clerk_error.metadata?.reverification?.level,
          );
          const retried = await fetcher(...args);
          if (isReverifyMarker(retried)) {
            throw new Error("Reverification did not complete. Try again.");
          }
          return retried as UnwrapReverify<Result>;
        }
        return result as UnwrapReverify<Result>;
      } catch (error) {
        if (errorCode(error) === "session_reverification_required") {
          await requestReverification("first_factor");
          const retried = await fetcher(...args);
          if (isReverifyMarker(retried)) {
            throw new Error("Reverification did not complete. Try again.", {
              cause: error,
            });
          }
          return retried as UnwrapReverify<Result>;
        }
        throw error;
      }
    },
    [fetcher, requestReverification],
  );

  return { run, confirm: null };
}
