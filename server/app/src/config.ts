import release from "@sikemux/protocol/release.json";

const { production, dev } = release.accounts;

function trimSlash(url: string): string {
  return url.replace(/\/+$/, "");
}

function metaContent(name: string): string | undefined {
  if (typeof document === "undefined") return undefined;
  const value = document
    .querySelector<HTMLMetaElement>(`meta[name="${name}"]`)
    ?.content?.trim();
  return value ? value : undefined;
}

/**
 * Resolves the API origin at runtime so one static web bundle works for Sikemux Cloud
 * (`app.sikemux.com`), dev servers, and self-hosted deployments (via `<meta name="sikemux-api-url">`,
 * `VITE_API_URL`, or same-origin hosting).
 */
export function resolveApiUrl(): string {
  const fromMeta = metaContent("sikemux-api-url");
  if (fromMeta) return trimSlash(fromMeta);

  const fromEnv = (import.meta.env.VITE_API_URL as string | undefined)?.trim();
  if (fromEnv) return trimSlash(fromEnv);

  if (import.meta.env.DEV) {
    return `http://127.0.0.1:${import.meta.env.VITE_API_PORT ?? dev.apiPort}`;
  }

  if (
    typeof location !== "undefined" &&
    location.hostname !== "app.sikemux.com" &&
    location.hostname !== "localhost" &&
    location.hostname !== "127.0.0.1"
  ) {
    return trimSlash(location.origin);
  }

  return trimSlash(production.apiUrl);
}

/** Where the web app finds the API and (in Clerk mode) Clerk. Both are public. */
export const config = {
  apiUrl: resolveApiUrl(),
  clerkPublishableKey: import.meta.env.DEV
    ? dev.clerkPublishableKey
    : production.clerkPublishableKey,
};
