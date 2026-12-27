const CLOUD_API_ORIGIN = "https://api.sikemux.com";
const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]", "::1"]);

/**
 * Normalizes a Sikemux server API origin to `scheme://host[:port]` with default
 * ports and trailing slash removed. Rejects non-HTTPS (except loopback),
 * credentials, paths, queries, and fragments.
 */
export function canonicalServerOrigin(raw?: string | null): string | null {
  const trimmed = raw?.trim() ?? "";
  if (!trimmed || trimmed.includes("?") || trimmed.includes("#")) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.username || parsed.password) return null;
  if (parsed.search || parsed.hash) return null;
  if (parsed.pathname && parsed.pathname !== "/") return null;
  const host = parsed.hostname.toLowerCase();
  if (!host) return null;
  const allowed =
    parsed.protocol === "https:" ||
    (parsed.protocol === "http:" && LOOPBACK_HOSTS.has(host));
  if (!allowed) return null;
  const formattedHost =
    host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  const port = parsed.port;
  const isDefaultPort =
    (parsed.protocol === "https:" && port === "443") ||
    (parsed.protocol === "http:" && port === "80");
  return port && !isDefaultPort
    ? `${parsed.protocol}//${formattedHost}:${port}`
    : `${parsed.protocol}//${formattedHost}`;
}

/**
 * Builds the `sikemux://join` deep link for an org invite token.
 *
 * Sikemux Cloud keeps `sikemux://join#<token>` so older Cloud clients continue
 * to work. Self-hosted and local servers include `?server=<encodedOrigin>` so
 * clients route the invite strictly to that server.
 */
export function buildJoinDeepLink(
  token: string,
  apiOrigin?: string | null,
): string {
  const cleanToken = token.trim();
  const canonical = canonicalServerOrigin(apiOrigin);
  if (!canonical || canonical === CLOUD_API_ORIGIN) {
    return `sikemux://join#${cleanToken}`;
  }
  return `sikemux://join?server=${encodeURIComponent(canonical)}#${cleanToken}`;
}
