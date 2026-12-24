import { useCallback } from "react";

import { api, signedInToken } from "./api.ts";
import { useAppAuth } from "./auth/context.tsx";

export function useClient() {
  const { getToken } = useAppAuth();
  return useCallback(
    async (what: string) => api(await signedInToken(getToken, what)),
    [getToken],
  );
}
