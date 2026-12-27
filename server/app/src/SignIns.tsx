import { useAppAuth } from "./auth/context.tsx";
import type { AccountEvent, VaultUseRow } from "@sikemux/protocol";
import { useCallback, useEffect, useRef, useState } from "react";

import { api, problemText, signedInToken } from "./api.ts";

const SERVICE_NAMES: Record<string, string> = {
  "sikemux.github": "GitHub",
  "sikemux.gitlab": "GitLab",
  "sikemux.bitbucket": "Bitbucket",
  "sikemux.cloudflare": "Cloudflare",
  "sikemux.forgejo": "Forgejo",
  "sikemux.jira": "Jira",
  "sikemux.linear": "Linear",
  "sikemux.slack": "Slack",
  "sikemux.vercel": "Vercel",
  "sikemux.signoz": "SigNoz",
  "sikemux.rundeck": "Rundeck",
  "sikemux.googleplay": "Google Play",
  "sikemux.database": "Database",
  "sikemux.remote-mcp": "Remote MCP",
};

export const serviceName = (plugin: string) => SERVICE_NAMES[plugin] ?? plugin;

export type Load =
  | { state: "loading" }
  | { state: "failed"; message: string }
  | { state: "loaded"; uses: VaultUseRow[] };

/** Who used the vault's sign-ins lately, read once and again whenever the vault changes. */
export function useSignIns(ready: boolean) {
  const { isSignedIn, getToken } = useAppAuth();
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const reading = useRef(0);

  const read = useCallback(async () => {
    const attempt = ++reading.current;
    try {
      const token = await signedInToken(getToken, "see your sign-ins");
      const { uses } = await api(token).listVaultUses();
      if (attempt === reading.current) setLoad({ state: "loaded", uses });
    } catch (error) {
      if (attempt !== reading.current) return;
      setLoad((current) =>
        current.state === "loaded"
          ? current
          : { state: "failed", message: problemText(error) },
      );
    }
  }, [getToken]);

  useEffect(() => {
    if (!ready || !isSignedIn) return;
    void read();
    return () => {
      reading.current += 1;
    };
  }, [ready, isSignedIn, read]);

  const apply = (events: AccountEvent[]) => {
    if (events.some((event) => event.type === "vault.changed")) void read();
  };

  return { load, reload: () => void read(), apply };
}

export interface SignInHost {
  key: string;
  name: string;
  lastAt: string;
}

export interface SignIn {
  entryId: string;
  plugin: string;
  lastAt: string;
  hosts: SignInHost[];
}

/** The rows come one for each entry, host and agent; a sign-in is one entry, shown once per host. */
export function bySignIn(uses: VaultUseRow[]): SignIn[] {
  const signIns = new Map<
    string,
    { plugin: string; hosts: Map<string, SignInHost> }
  >();
  for (const use of uses) {
    let signIn = signIns.get(use.entryId);
    if (signIn === undefined) {
      signIn = { plugin: use.plugin, hosts: new Map() };
      signIns.set(use.entryId, signIn);
    }
    // Every host that left reads the same, so they share one row.
    const key = use.hostName === null ? "" : use.hostKey;
    const host = signIn.hosts.get(key);
    if (host === undefined)
      signIn.hosts.set(key, {
        key,
        name: use.hostName ?? "A host that left",
        lastAt: use.lastAt,
      });
    else if (use.lastAt > host.lastAt) host.lastAt = use.lastAt;
  }
  return [...signIns]
    .map(([entryId, { plugin, hosts }]) => {
      const sorted = [...hosts.values()].sort((a, b) =>
        b.lastAt.localeCompare(a.lastAt),
      );
      return {
        entryId,
        plugin,
        lastAt: sorted[0]?.lastAt ?? "",
        hosts: sorted,
      };
    })
    .sort((a, b) => b.lastAt.localeCompare(a.lastAt));
}
