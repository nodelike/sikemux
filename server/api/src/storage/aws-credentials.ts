import { readFile } from "node:fs/promises";

export type AwsCredentialSource = "env" | "ecs" | "web_identity" | "imds";

export interface AwsCredentials {
  accessKeyId: string;
  secretAccessKey: string;
  sessionToken?: string | null;
  expiresAtMs?: number | null;
  source?: AwsCredentialSource;
}

export interface AwsCredentialProviderOptions {
  env?: NodeJS.ProcessEnv;
  fetchImpl?: typeof fetch;
  readFileImpl?: (path: string, encoding: "utf8") => Promise<string>;
  region?: string;
  imdsBaseUrl?: string;
  ecsBaseUrl?: string;
  stsEndpoint?: string;
  timeoutMs?: number;
  now?: () => number;
}

export type AwsCredentialProvider = () => Promise<AwsCredentials | null>;

export interface AwsCredentialCache extends AwsCredentialProvider {
  invalidate(): void;
}

const DEFAULT_IMDS_BASE_URL = "http://169.254.169.254";
const DEFAULT_ECS_BASE_URL = "http://169.254.170.2";
const DEFAULT_METADATA_TIMEOUT_MS = 2_000;
const DEFAULT_REFRESH_SKEW_MS = 5 * 60_000;
const IMDS_TOKEN_TTL_SECONDS = "21600";

function trimNonEmpty(value: string | undefined): string | null {
  const trimmed = value?.trim();
  return trimmed ? trimmed : null;
}

function parseExpirationMs(raw: unknown): number | null {
  if (typeof raw !== "string" || !raw.trim()) return null;
  const parsed = Date.parse(raw);
  return Number.isFinite(parsed) ? parsed : null;
}

function parseJsonCredentials(
  payload: unknown,
  source: AwsCredentialSource,
): AwsCredentials | null {
  if (!payload || typeof payload !== "object") return null;
  const record = payload as Record<string, unknown>;
  const accessKeyId =
    typeof record.AccessKeyId === "string" ? record.AccessKeyId.trim() : "";
  const secretAccessKey =
    typeof record.SecretAccessKey === "string"
      ? record.SecretAccessKey.trim()
      : "";
  if (!accessKeyId || !secretAccessKey) return null;
  const token =
    typeof record.Token === "string" && record.Token.trim()
      ? record.Token.trim()
      : null;
  return {
    accessKeyId,
    secretAccessKey,
    sessionToken: token,
    expiresAtMs: parseExpirationMs(record.Expiration),
    source,
  };
}

function isAllowedEcsFullUri(raw: string): boolean {
  const parsed = URL.parse(raw);
  if (!parsed) return false;
  if (parsed.protocol === "https:") return true;
  if (parsed.protocol !== "http:") return false;
  const host = parsed.hostname.toLowerCase();
  return (
    host === "127.0.0.1" ||
    host === "localhost" ||
    host === "[::1]" ||
    host === "::1" ||
    host === "169.254.170.2" ||
    host === "169.254.170.23"
  );
}

async function resolveEcsCredentials(
  env: NodeJS.ProcessEnv,
  fetchImpl: typeof fetch,
  readFileImpl: (path: string, encoding: "utf8") => Promise<string>,
  ecsBaseUrl: string,
  timeoutMs: number,
): Promise<AwsCredentials | null> {
  const relativeUri = trimNonEmpty(env.AWS_CONTAINER_CREDENTIALS_RELATIVE_URI);
  const fullUri = trimNonEmpty(env.AWS_CONTAINER_CREDENTIALS_FULL_URI);

  let url: string;
  if (relativeUri) {
    if (!relativeUri.startsWith("/")) return null;
    url = `${ecsBaseUrl.replace(/\/+$/, "")}${relativeUri}`;
  } else if (fullUri) {
    if (!isAllowedEcsFullUri(fullUri)) return null;
    url = fullUri;
  } else {
    return null;
  }

  const headers: Record<string, string> = {};
  const authToken = trimNonEmpty(env.AWS_CONTAINER_AUTHORIZATION_TOKEN);
  const authTokenFile = trimNonEmpty(
    env.AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE,
  );
  if (authToken) {
    headers.authorization = authToken;
  } else if (authTokenFile) {
    try {
      const tokenFromFile = (await readFileImpl(authTokenFile, "utf8")).trim();
      if (tokenFromFile) headers.authorization = tokenFromFile;
    } catch {
      return null;
    }
  }

  try {
    const response = await fetchImpl(url, {
      method: "GET",
      headers,
      redirect: "error",
      signal: AbortSignal.timeout(timeoutMs),
    });
    if (!response.ok) {
      await response.body?.cancel().catch(() => {});
      return null;
    }
    return parseJsonCredentials(await response.json(), "ecs");
  } catch {
    return null;
  }
}

function decodeXmlEntities(value: string): string {
  return value.replace(
    /&(?:amp|lt|gt|quot|apos|#(\d+)|#x([0-9a-fA-F]+));/g,
    (match, dec: string | undefined, hex: string | undefined) => {
      if (dec) {
        const cp = Number.parseInt(dec, 10);
        return cp <= 0x10ffff ? String.fromCodePoint(cp) : match;
      }
      if (hex) {
        const cp = Number.parseInt(hex, 16);
        return cp <= 0x10ffff ? String.fromCodePoint(cp) : match;
      }
      switch (match) {
        case "&amp;":
          return "&";
        case "&lt;":
          return "<";
        case "&gt;":
          return ">";
        case "&quot;":
          return '"';
        case "&apos;":
          return "'";
        default:
          return match;
      }
    },
  );
}

function extractXmlTag(xml: string, tag: string): string | null {
  const match = new RegExp(`<${tag}>([^<]+)</${tag}>`).exec(xml);
  const value = match?.[1]?.trim();
  if (!value) return null;
  return decodeXmlEntities(value);
}

async function resolveWebIdentityCredentials(
  env: NodeJS.ProcessEnv,
  fetchImpl: typeof fetch,
  readFileImpl: (path: string, encoding: "utf8") => Promise<string>,
  region: string | null,
  stsEndpoint: string | undefined,
  timeoutMs: number,
): Promise<AwsCredentials | null> {
  const tokenFile = trimNonEmpty(env.AWS_WEB_IDENTITY_TOKEN_FILE);
  const roleArn = trimNonEmpty(env.AWS_ROLE_ARN);
  if (!tokenFile || !roleArn) return null;

  let webIdentityToken: string;
  try {
    webIdentityToken = (await readFileImpl(tokenFile, "utf8")).trim();
  } catch {
    return null;
  }
  if (!webIdentityToken) return null;

  const sessionName = trimNonEmpty(env.AWS_ROLE_SESSION_NAME) ?? "sikemux-api";
  const endpoint =
    stsEndpoint ??
    (region && region !== "auto"
      ? `https://sts.${region}.amazonaws.com/`
      : "https://sts.amazonaws.com/");

  const body = new URLSearchParams({
    Action: "AssumeRoleWithWebIdentity",
    Version: "2011-06-15",
    RoleArn: roleArn,
    RoleSessionName: sessionName,
    WebIdentityToken: webIdentityToken,
  }).toString();

  try {
    const response = await fetchImpl(endpoint, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded; charset=utf-8",
        accept: "text/xml",
      },
      body,
      redirect: "error",
      signal: AbortSignal.timeout(timeoutMs),
    });
    if (!response.ok) {
      await response.body?.cancel().catch(() => {});
      return null;
    }
    const xml = await response.text();
    const accessKeyId = extractXmlTag(xml, "AccessKeyId");
    const secretAccessKey = extractXmlTag(xml, "SecretAccessKey");
    if (!accessKeyId || !secretAccessKey) return null;
    return {
      accessKeyId,
      secretAccessKey,
      sessionToken: extractXmlTag(xml, "SessionToken"),
      expiresAtMs: parseExpirationMs(extractXmlTag(xml, "Expiration")),
      source: "web_identity",
    };
  } catch {
    return null;
  }
}

async function resolveImdsCredentials(
  env: NodeJS.ProcessEnv,
  fetchImpl: typeof fetch,
  imdsBaseUrl: string,
  timeoutMs: number,
): Promise<AwsCredentials | null> {
  if (env.AWS_EC2_METADATA_DISABLED?.trim().toLowerCase() === "true") {
    return null;
  }

  const base = imdsBaseUrl.replace(/\/+$/, "");
  try {
    const tokenResponse = await fetchImpl(`${base}/latest/api/token`, {
      method: "PUT",
      headers: {
        "x-aws-ec2-metadata-token-ttl-seconds": IMDS_TOKEN_TTL_SECONDS,
      },
      redirect: "error",
      signal: AbortSignal.timeout(timeoutMs),
    });
    if (!tokenResponse.ok) {
      await tokenResponse.body?.cancel().catch(() => {});
      return null;
    }
    const imdsToken = (await tokenResponse.text()).trim();
    if (!imdsToken) return null;

    const rolesResponse = await fetchImpl(
      `${base}/latest/meta-data/iam/security-credentials/`,
      {
        method: "GET",
        headers: { "x-aws-ec2-metadata-token": imdsToken },
        redirect: "error",
        signal: AbortSignal.timeout(timeoutMs),
      },
    );
    if (!rolesResponse.ok) {
      await rolesResponse.body?.cancel().catch(() => {});
      return null;
    }
    const roleName = (await rolesResponse.text())
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find((line) => line.length > 0);
    if (!roleName) return null;

    const credsResponse = await fetchImpl(
      `${base}/latest/meta-data/iam/security-credentials/${encodeURIComponent(roleName)}`,
      {
        method: "GET",
        headers: { "x-aws-ec2-metadata-token": imdsToken },
        redirect: "error",
        signal: AbortSignal.timeout(timeoutMs),
      },
    );
    if (!credsResponse.ok) {
      await credsResponse.body?.cancel().catch(() => {});
      return null;
    }
    return parseJsonCredentials(await credsResponse.json(), "imds");
  } catch {
    return null;
  }
}

/**
 * Resolves AWS credentials via the standard default provider chain:
 * env vars -> ECS container task role -> EKS IRSA web identity -> EC2 IMDSv2.
 */
export async function resolveAwsCredentials(
  options: AwsCredentialProviderOptions = {},
): Promise<AwsCredentials | null> {
  const env = options.env ?? process.env;
  const fetchImpl = options.fetchImpl ?? fetch;
  const readFileImpl =
    options.readFileImpl ??
    ((path: string, encoding: "utf8") => readFile(path, encoding));
  const timeoutMs = options.timeoutMs ?? DEFAULT_METADATA_TIMEOUT_MS;
  const region =
    trimNonEmpty(options.region) ??
    trimNonEmpty(env.AWS_REGION) ??
    trimNonEmpty(env.AWS_DEFAULT_REGION);

  const envAccessKey = trimNonEmpty(env.AWS_ACCESS_KEY_ID);
  const envSecretKey = trimNonEmpty(env.AWS_SECRET_ACCESS_KEY);
  if (envAccessKey && envSecretKey) {
    return {
      accessKeyId: envAccessKey,
      secretAccessKey: envSecretKey,
      sessionToken: trimNonEmpty(env.AWS_SESSION_TOKEN),
      expiresAtMs: null,
      source: "env",
    };
  }

  const ecs = await resolveEcsCredentials(
    env,
    fetchImpl,
    readFileImpl,
    options.ecsBaseUrl ?? DEFAULT_ECS_BASE_URL,
    timeoutMs,
  );
  if (ecs) return ecs;

  const webIdentity = await resolveWebIdentityCredentials(
    env,
    fetchImpl,
    readFileImpl,
    region,
    options.stsEndpoint,
    timeoutMs,
  );
  if (webIdentity) return webIdentity;

  return resolveImdsCredentials(
    env,
    fetchImpl,
    options.imdsBaseUrl ?? DEFAULT_IMDS_BASE_URL,
    timeoutMs,
  );
}

/**
 * Caches resolved AWS credentials in memory and refreshes temporary IAM role
 * tokens before they expire.
 */
export function createAwsCredentialCache(
  options: AwsCredentialProviderOptions & {
    refreshSkewMs?: number;
    provider?: AwsCredentialProvider;
  } = {},
): AwsCredentialCache {
  const now = options.now ?? (() => Date.now());
  const refreshSkewMs = options.refreshSkewMs ?? DEFAULT_REFRESH_SKEW_MS;
  const provider = options.provider ?? (() => resolveAwsCredentials(options));

  let cached: AwsCredentials | null = null;
  let inflight: Promise<AwsCredentials | null> | null = null;
  let generation = 0;

  const isUnexpired = (creds: AwsCredentials | null): creds is AwsCredentials =>
    creds !== null && (creds.expiresAtMs == null || now() < creds.expiresAtMs);

  const get = (async () => {
    if (
      cached &&
      (cached.expiresAtMs == null || now() + refreshSkewMs < cached.expiresAtMs)
    ) {
      return cached;
    }

    if (!inflight) {
      const startedGen = generation;
      const previous = cached;
      const pending = provider()
        .then((next) => {
          if (startedGen !== generation) {
            return inflight ?? cached;
          }
          if (next) {
            cached = next;
            return next;
          }
          if (isUnexpired(previous)) {
            cached = previous;
            return previous;
          }
          cached = null;
          return null;
        })
        .catch((error) => {
          if (startedGen !== generation) {
            return inflight ?? cached;
          }
          if (isUnexpired(previous)) {
            cached = previous;
            return previous;
          }
          throw error;
        })
        .finally(() => {
          if (inflight === pending) {
            inflight = null;
          }
        });
      inflight = pending;
    }

    return inflight;
  }) as AwsCredentialCache;

  get.invalidate = () => {
    generation += 1;
    cached = null;
    inflight = null;
  };

  return get;
}
