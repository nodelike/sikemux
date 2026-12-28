import { createHash, createHmac } from "node:crypto";

import { settingsFrom } from "../env.ts";
import {
  createAwsCredentialCache,
  type AwsCredentialCache,
  type AwsCredentialProviderOptions,
} from "./aws-credentials.ts";

export const DEFAULT_REGION = "auto";
const SERVICE = "s3";
const UNSIGNED_PAYLOAD = "UNSIGNED-PAYLOAD";
const DELETE_BATCH = 16;
const EXPIRED_TOKEN_RE =
  /ExpiredToken|ExpiredTokenException|InvalidToken|TokenRefreshRequired/i;

export interface R2Settings {
  endpoint: string;
  bucket: string;
  /** SigV4 signing region: defaults to "auto" for Cloudflare R2, or e.g. "us-east-1" for AWS S3. */
  region?: string;
  accessKeyId: string;
  secretAccessKey: string;
  /** Optional STS / IAM role session token for temporary AWS credentials. */
  sessionToken?: string | null;
  /** Optional AWS KMS key ID or ARN for S3 SSE-KMS (`x-amz-server-side-encryption: aws:kms`). */
  kmsKeyId?: string | null;
  /** Whether browsers may fetch shared page blobs directly from the bucket via presigned GET URLs. */
  directBrowserReads?: boolean;
  /** True when S3 credentials should be resolved dynamically via AWS IAM role / default provider chain. */
  useIamCredentials?: boolean;
  /** Public CDN origin mapped to this bucket (for immutable public assets), or null. */
  publicOrigin: string | null;
}

export interface R2Head {
  size: number;
  contentType: string | null;
  etag: string | null;
}

export interface R2Object {
  body: ReadableStream<Uint8Array>;
  size: number | null;
  contentType: string | null;
  etag: string | null;
  status?: number;
  contentRange?: string | null;
}

export interface R2ListedObject {
  key: string;
  lastModifiedMs: number;
}

export interface R2PutOptions {
  contentType?: string;
  cacheControl?: string;
  contentDisposition?: string;
}

export interface R2PresignOptions {
  expiresSeconds?: number;
  responseContentType?: string;
  responseCacheControl?: string;
  responseContentDisposition?: string;
}

export interface R2PresignPutOptions {
  expiresSeconds?: number;
  contentLength?: number;
  contentType?: string;
}

function sha256Hex(data: Uint8Array | string): string {
  return createHash("sha256").update(data).digest("hex");
}

function hmac(key: Uint8Array | string, data: string): Buffer {
  return createHmac("sha256", key).update(data).digest();
}

function encodeRfc3986(value: string): string {
  return encodeURIComponent(value).replace(
    /[!'()*]/g,
    (ch) => `%${ch.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

function encodeKey(key: string): string {
  return key.split("/").map(encodeRfc3986).join("/");
}

function amzTimestamps(now: Date): { amzDate: string; dateStamp: string } {
  const iso = now.toISOString().replace(/[:-]|\.\d{3}/g, "");
  return { amzDate: iso, dateStamp: iso.slice(0, 8) };
}

function signingKey(
  secretAccessKey: string,
  dateStamp: string,
  region: string,
): Buffer {
  const kDate = hmac(`AWS4${secretAccessKey}`, dateStamp);
  const kRegion = hmac(kDate, region);
  const kService = hmac(kRegion, SERVICE);
  return hmac(kService, "aws4_request");
}

function canonicalQuery(
  params: ReadonlyArray<readonly [string, string]>,
): string {
  return [...params]
    .map(([k, v]) => [encodeRfc3986(k), encodeRfc3986(v)] as const)
    .sort((a, b) =>
      a[0] === b[0]
        ? a[1] < b[1]
          ? -1
          : a[1] > b[1]
            ? 1
            : 0
        : a[0] < b[0]
          ? -1
          : 1,
    )
    .map(([k, v]) => `${k}=${v}`)
    .join("&");
}

function decodeXml(value: string): string {
  return value.replace(
    /&(?:amp|lt|gt|quot|apos|#(\d+)|#x([0-9a-fA-F]+));/g,
    (match, dec: string | undefined, hex: string | undefined) => {
      if (dec) return String.fromCodePoint(Number.parseInt(dec, 10));
      if (hex) return String.fromCodePoint(Number.parseInt(hex, 16));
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

function parseListXml(xml: string): {
  objects: R2ListedObject[];
  nextToken: string | null;
} {
  const objects: R2ListedObject[] = [];
  for (const match of xml.matchAll(/<Contents>([\s\S]*?)<\/Contents>/g)) {
    const block = match[1] ?? "";
    const keyMatch = /<Key>([\s\S]*?)<\/Key>/.exec(block);
    if (!keyMatch?.[1]) continue;
    const modMatch = /<LastModified>([\s\S]*?)<\/LastModified>/.exec(block);
    const parsed = modMatch?.[1] ? Date.parse(decodeXml(modMatch[1])) : NaN;
    objects.push({
      key: decodeXml(keyMatch[1]),
      lastModifiedMs: Number.isNaN(parsed) ? Infinity : parsed,
    });
  }
  const truncated = /<IsTruncated>\s*true\s*<\/IsTruncated>/i.test(xml);
  const tokenMatch = truncated
    ? /<NextContinuationToken>([\s\S]*?)<\/NextContinuationToken>/.exec(xml)
    : null;
  return {
    objects,
    nextToken: tokenMatch?.[1] ? decodeXml(tokenMatch[1]) : null,
  };
}

function parseOptionalToggle(
  raw: string | null,
  name: string,
  problems: string[],
): boolean | undefined {
  if (raw === null) return undefined;
  const normalized = raw.toLowerCase();
  if (["true", "1", "yes", "on"].includes(normalized)) return true;
  if (["false", "0", "no", "off"].includes(normalized)) return false;
  problems.push(`${name} is not true or false`);
  return undefined;
}

/**
 * Reads S3 / Cloudflare R2 settings from the environment; returns null when none are set.
 * Supports R2_* variables (defaulting region to "auto"), standard S3_* variables
 * (S3_REGION / R2_REGION, S3_ENDPOINT, S3_BUCKET, S3_KMS_KEY_ID, S3_DIRECT_READS,
 * S3_ACCESS_KEY_ID, S3_SECRET_ACCESS_KEY, S3_SESSION_TOKEN / AWS_SESSION_TOKEN),
 * AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY fallback, and AWS IAM role credentials when
 * S3_BUCKET + (S3_REGION or S3_ENDPOINT) are set without static keys.
 */
export function readR2Settings(
  env: NodeJS.ProcessEnv,
  problems: string[],
): R2Settings | null {
  const { optional } = settingsFrom(env, problems);
  const bucket = optional("R2_BUCKET") ?? optional("S3_BUCKET") ?? null;
  const explicitAccessKeyId =
    optional("R2_ACCESS_KEY_ID") ?? optional("S3_ACCESS_KEY_ID") ?? null;
  const explicitSecretAccessKey =
    optional("R2_SECRET_ACCESS_KEY") ??
    optional("S3_SECRET_ACCESS_KEY") ??
    null;
  const accountId = optional("R2_ACCOUNT_ID") ?? null;
  const rawEndpoint =
    optional("R2_ENDPOINT") ?? optional("S3_ENDPOINT") ?? null;
  const rawRegion = optional("S3_REGION") ?? optional("R2_REGION") ?? null;
  const kmsKeyId = optional("S3_KMS_KEY_ID") ?? null;
  const publicOrigin =
    optional("R2_PUBLIC_ORIGIN") ?? optional("S3_PUBLIC_ORIGIN") ?? null;
  const rawDirectReads =
    optional("S3_DIRECT_READS") ?? optional("R2_DIRECT_READS") ?? null;

  // A standalone S3_REGION / S3_KMS_KEY_ID without any bucket, endpoint, account, or keys
  // (e.g. Compose defaults or SES-only setups) does not configure object storage.
  const anySet =
    bucket !== null ||
    explicitAccessKeyId !== null ||
    explicitSecretAccessKey !== null ||
    accountId !== null ||
    rawEndpoint !== null ||
    publicOrigin !== null;
  if (!anySet) return null;

  let accessKeyId = explicitAccessKeyId;
  let secretAccessKey = explicitSecretAccessKey;
  if (accessKeyId === null && secretAccessKey === null) {
    const awsAccessKey = optional("AWS_ACCESS_KEY_ID") ?? null;
    const awsSecretKey = optional("AWS_SECRET_ACCESS_KEY") ?? null;
    if (awsAccessKey && awsSecretKey) {
      accessKeyId = awsAccessKey;
      secretAccessKey = awsSecretKey;
    }
  }
  const sessionToken =
    optional("S3_SESSION_TOKEN") ??
    optional("R2_SESSION_TOKEN") ??
    optional("AWS_SESSION_TOKEN") ??
    null;

  const region = rawRegion ?? DEFAULT_REGION;
  if (!/^[a-z0-9-]+$/i.test(region))
    problems.push("S3_REGION / R2_REGION is not a valid region name");

  if (!bucket) problems.push("R2_BUCKET (or S3_BUCKET) is not set");
  if (accountId && !/^[0-9a-f]{32}$/i.test(accountId))
    problems.push("R2_ACCOUNT_ID is not a 32-character Cloudflare account id");

  const canUseAwsIam =
    accountId === null &&
    accessKeyId === null &&
    secretAccessKey === null &&
    ((rawRegion !== null && rawRegion !== DEFAULT_REGION) ||
      rawEndpoint !== null);

  if (!canUseAwsIam) {
    if (!accessKeyId)
      problems.push("R2_ACCESS_KEY_ID (or S3_ACCESS_KEY_ID) is not set");
    if (!secretAccessKey)
      problems.push(
        "R2_SECRET_ACCESS_KEY (or S3_SECRET_ACCESS_KEY) is not set",
      );
  }

  const endpoint =
    rawEndpoint ??
    (accountId
      ? `https://${accountId}.r2.cloudflarestorage.com`
      : rawRegion && rawRegion !== DEFAULT_REGION
        ? `https://s3.${rawRegion}.amazonaws.com`
        : "");
  if (!endpoint)
    problems.push(
      "R2_ACCOUNT_ID, R2_ENDPOINT, S3_ENDPOINT, or S3_REGION is required when object storage is configured",
    );
  if (rawEndpoint) {
    const parsed = URL.parse(rawEndpoint);
    if (
      !parsed ||
      (parsed.protocol !== "https:" && parsed.protocol !== "http:") ||
      rawEndpoint.endsWith("/")
    )
      problems.push(
        "R2_ENDPOINT / S3_ENDPOINT is not an http(s) URL without a trailing slash",
      );
  }

  if (kmsKeyId !== null && /[^\x21-\x7e]/.test(kmsKeyId))
    problems.push("S3_KMS_KEY_ID must not contain whitespace or control chars");

  const directBrowserReads = parseOptionalToggle(
    rawDirectReads,
    "S3_DIRECT_READS / R2_DIRECT_READS",
    problems,
  );

  if (publicOrigin !== null) {
    const parsed = URL.parse(publicOrigin);
    if (
      !parsed ||
      (parsed.protocol !== "https:" && parsed.protocol !== "http:") ||
      parsed.origin !== publicOrigin
    )
      problems.push(
        "R2_PUBLIC_ORIGIN / S3_PUBLIC_ORIGIN is not an origin like https://assets.sikemux.com",
      );
  }

  if (!bucket || !endpoint) return null;
  if (!canUseAwsIam && (!accessKeyId || !secretAccessKey)) return null;
  return {
    endpoint,
    bucket,
    region,
    accessKeyId: accessKeyId ?? "",
    secretAccessKey: secretAccessKey ?? "",
    sessionToken: canUseAwsIam ? null : sessionToken,
    publicOrigin,
    ...(kmsKeyId ? { kmsKeyId } : {}),
    ...(directBrowserReads !== undefined ? { directBrowserReads } : {}),
    ...(canUseAwsIam ? { useIamCredentials: true } : {}),
  };
}

/**
 * Minimal AWS Signature V4 client for Cloudflare R2 and S3-compatible object storage (path-style S3 API).
 * Zero external SDK dependencies; supports streaming reads, verified PUTs, KMS SSE, dynamic AWS IAM
 * credentials, listing, and presigned GET/PUT URLs.
 */
export class R2Client {
  readonly bucket: string;
  readonly region: string;
  readonly publicOrigin: string | null;
  readonly kmsKeyId: string | null;
  readonly directBrowserReads: boolean;
  private readonly endpoint: URL;
  private readonly basePath: string;
  private accessKeyId: string;
  private secretAccessKey: string;
  private sessionToken: string | null;
  private credentialVersion = 0;
  private forcedRefresh: Promise<boolean> | null = null;
  private readonly credentialsProvider: AwsCredentialCache | null;
  private readonly fetchImpl: typeof fetch;
  private readonly now: () => Date;

  constructor(
    settings: R2Settings,
    options: {
      fetch?: typeof fetch;
      now?: () => Date;
      credentialsProvider?: AwsCredentialCache | null;
    } = {},
  ) {
    this.endpoint = new URL(settings.endpoint);
    this.basePath = this.endpoint.pathname.replace(/\/+$/, "");
    this.bucket = settings.bucket;
    this.region = settings.region?.trim() || DEFAULT_REGION;
    this.accessKeyId = settings.accessKeyId;
    this.secretAccessKey = settings.secretAccessKey;
    this.sessionToken = settings.sessionToken ?? null;
    this.kmsKeyId = settings.kmsKeyId?.trim() || null;
    this.publicOrigin = settings.publicOrigin;
    // Cloudflare R2 buckets are configured with browser CORS for direct presigned GETs;
    // generic AWS S3 / self-hosted buckets usually lack CORS, so default to API-proxied reads.
    this.directBrowserReads =
      settings.directBrowserReads ??
      (this.region === DEFAULT_REGION ||
        this.endpoint.hostname.endsWith(".r2.cloudflarestorage.com"));
    this.credentialsProvider = options.credentialsProvider ?? null;
    this.fetchImpl = options.fetch ?? fetch;
    this.now = options.now ?? (() => new Date());
  }

  get hasDynamicCredentials(): boolean {
    return this.credentialsProvider !== null;
  }

  private applyCredentials(
    creds: {
      accessKeyId: string;
      secretAccessKey: string;
      sessionToken?: string | null;
    },
    bumpVersion: boolean,
  ): void {
    const nextToken = creds.sessionToken ?? null;
    const changed =
      this.accessKeyId !== creds.accessKeyId ||
      this.secretAccessKey !== creds.secretAccessKey ||
      this.sessionToken !== nextToken;
    this.accessKeyId = creds.accessKeyId;
    this.secretAccessKey = creds.secretAccessKey;
    this.sessionToken = nextToken;
    if (changed || bumpVersion) this.credentialVersion += 1;
  }

  async refreshCredentials(force = false): Promise<boolean> {
    const provider = this.credentialsProvider;
    if (!provider) return false;
    if (force) {
      if (!this.forcedRefresh) {
        const pending = (async () => {
          provider.invalidate();
          const creds = await provider();
          if (!creds) return false;
          this.applyCredentials(creds, true);
          return true;
        })().finally(() => {
          if (this.forcedRefresh === pending) this.forcedRefresh = null;
        });
        this.forcedRefresh = pending;
      }
      return this.forcedRefresh;
    }
    if (this.forcedRefresh) return this.forcedRefresh;
    const creds = await provider();
    if (!creds) return false;
    this.applyCredentials(creds, false);
    return true;
  }

  private async refreshExpiredCredentials(
    staleVersion: number,
    staleKey: string,
    staleToken: string | null,
  ): Promise<boolean> {
    if (this.forcedRefresh) return this.forcedRefresh;
    if (
      this.credentialVersion !== staleVersion ||
      this.accessKeyId !== staleKey ||
      this.sessionToken !== staleToken
    ) {
      return this.refreshCredentials(false);
    }
    return this.refreshCredentials(true);
  }

  private canonicalUri(key?: string): string {
    const bucketPart = `/${encodeRfc3986(this.bucket)}`;
    const objectPart = key ? `/${encodeKey(key)}` : "";
    return `${this.basePath}${bucketPart}${objectPart}`;
  }

  private signedHeaders(
    method: string,
    uri: string,
    query: string,
    extraHeaders: Record<string, string>,
    payloadHash: string,
  ): Record<string, string> {
    const { amzDate, dateStamp } = amzTimestamps(this.now());
    const headers: Record<string, string> = {
      host: this.endpoint.host,
      "x-amz-content-sha256": payloadHash,
      "x-amz-date": amzDate,
      ...(this.sessionToken
        ? { "x-amz-security-token": this.sessionToken }
        : {}),
    };
    for (const [k, v] of Object.entries(extraHeaders)) {
      headers[k.toLowerCase()] = v.trim();
    }
    const sortedNames = Object.keys(headers).sort();
    const canonicalHeaders = sortedNames
      .map((name) => `${name}:${headers[name]}\n`)
      .join("");
    const signedHeaderList = sortedNames.join(";");
    const canonicalRequest = [
      method,
      uri,
      query,
      canonicalHeaders,
      signedHeaderList,
      payloadHash,
    ].join("\n");
    const scope = `${dateStamp}/${this.region}/${SERVICE}/aws4_request`;
    const stringToSign = [
      "AWS4-HMAC-SHA256",
      amzDate,
      scope,
      sha256Hex(canonicalRequest),
    ].join("\n");
    const signature = createHmac(
      "sha256",
      signingKey(this.secretAccessKey, dateStamp, this.region),
    )
      .update(stringToSign)
      .digest("hex");

    const outgoing: Record<string, string> = {
      authorization: `AWS4-HMAC-SHA256 Credential=${this.accessKeyId}/${scope}, SignedHeaders=${signedHeaderList}, Signature=${signature}`,
      "x-amz-content-sha256": payloadHash,
      "x-amz-date": amzDate,
      ...(this.sessionToken
        ? { "x-amz-security-token": this.sessionToken }
        : {}),
    };
    for (const [k, v] of Object.entries(extraHeaders)) outgoing[k] = v;
    return outgoing;
  }

  private async request(
    method: string,
    key: string | undefined,
    {
      queryParams = [],
      headers = {},
      body,
      signal,
    }: {
      queryParams?: ReadonlyArray<readonly [string, string]>;
      headers?: Record<string, string>;
      body?: Uint8Array;
      signal?: AbortSignal;
    } = {},
  ): Promise<Response> {
    if (this.credentialsProvider) {
      const ok = await this.refreshCredentials(false);
      if (!ok) {
        throw new Error(
          "AWS IAM credentials for S3 are unavailable or expired and could not be refreshed.",
        );
      }
    }
    const uri = this.canonicalUri(key);
    const query = canonicalQuery(queryParams);
    const payloadHash = body ? sha256Hex(body) : sha256Hex("");
    let usedVersion = this.credentialVersion;
    let usedKey = this.accessKeyId;
    let usedToken = this.sessionToken;
    const send = () => {
      usedVersion = this.credentialVersion;
      usedKey = this.accessKeyId;
      usedToken = this.sessionToken;
      const signed = this.signedHeaders(
        method,
        uri,
        query,
        headers,
        payloadHash,
      );
      const url = `${this.endpoint.origin}${uri}${query ? `?${query}` : ""}`;
      return this.fetchImpl(url, {
        method,
        headers: signed,
        ...(body ? { body: new Uint8Array(body) } : {}),
        ...(signal ? { signal } : {}),
      });
    };
    const response = await send();
    if (
      this.credentialsProvider &&
      (response.status === 400 || response.status === 403)
    ) {
      const detail = await response
        .clone()
        .text()
        .catch(() => "");
      if (EXPIRED_TOKEN_RE.test(detail)) {
        await response.body?.cancel().catch(() => {});
        const refreshed = await this.refreshExpiredCredentials(
          usedVersion,
          usedKey,
          usedToken,
        );
        if (!refreshed) {
          throw new Error(
            "AWS IAM credentials for S3 expired and could not be refreshed.",
          );
        }
        return send();
      }
    }
    return response;
  }

  /** Public CDN URL for `key` when R2_PUBLIC_ORIGIN is configured, else null. */
  publicUrl(key: string): string | null {
    if (!this.publicOrigin) return null;
    return `${this.publicOrigin}/${encodeKey(key)}`;
  }

  /** Synchronously signs a time-limited GET URL pointing straight at R2. */
  presignGet(key: string, options: R2PresignOptions = {}): string {
    const expiresSeconds = Math.max(
      1,
      Math.min(604_800, Math.round(options.expiresSeconds ?? 300)),
    );
    const { amzDate, dateStamp } = amzTimestamps(this.now());
    const scope = `${dateStamp}/${this.region}/${SERVICE}/aws4_request`;
    const uri = this.canonicalUri(key);
    const params: Array<[string, string]> = [
      ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
      ["X-Amz-Credential", `${this.accessKeyId}/${scope}`],
      ["X-Amz-Date", amzDate],
      ["X-Amz-Expires", String(expiresSeconds)],
      ["X-Amz-SignedHeaders", "host"],
    ];
    if (this.sessionToken)
      params.push(["X-Amz-Security-Token", this.sessionToken]);
    if (options.responseContentType)
      params.push(["response-content-type", options.responseContentType]);
    if (options.responseCacheControl)
      params.push(["response-cache-control", options.responseCacheControl]);
    if (options.responseContentDisposition)
      params.push([
        "response-content-disposition",
        options.responseContentDisposition,
      ]);

    const query = canonicalQuery(params);
    const canonicalRequest = [
      "GET",
      uri,
      query,
      `host:${this.endpoint.host}\n`,
      "host",
      UNSIGNED_PAYLOAD,
    ].join("\n");
    const stringToSign = [
      "AWS4-HMAC-SHA256",
      amzDate,
      scope,
      sha256Hex(canonicalRequest),
    ].join("\n");
    const signature = createHmac(
      "sha256",
      signingKey(this.secretAccessKey, dateStamp, this.region),
    )
      .update(stringToSign)
      .digest("hex");
    return `${this.endpoint.origin}${uri}?${query}&X-Amz-Signature=${signature}`;
  }

  /** Synchronously signs a time-limited PUT URL pointing straight at R2 / S3. */
  presignPut(key: string, options: R2PresignPutOptions = {}): string {
    const expiresSeconds = Math.max(
      1,
      Math.min(604_800, Math.round(options.expiresSeconds ?? 900)),
    );
    const { amzDate, dateStamp } = amzTimestamps(this.now());
    const scope = `${dateStamp}/${this.region}/${SERVICE}/aws4_request`;
    const uri = this.canonicalUri(key);
    const signed: Record<string, string> = { host: this.endpoint.host };
    if (options.contentLength !== undefined)
      signed["content-length"] = String(options.contentLength);
    if (options.contentType)
      signed["content-type"] = options.contentType.trim();
    const sortedNames = Object.keys(signed).sort();
    const canonicalHeaders = sortedNames
      .map((name) => `${name}:${signed[name]}\n`)
      .join("");
    const signedHeaderList = sortedNames.join(";");
    const params: Array<[string, string]> = [
      ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
      ["X-Amz-Credential", `${this.accessKeyId}/${scope}`],
      ["X-Amz-Date", amzDate],
      ["X-Amz-Expires", String(expiresSeconds)],
      ["X-Amz-SignedHeaders", signedHeaderList],
    ];
    if (this.sessionToken)
      params.push(["X-Amz-Security-Token", this.sessionToken]);
    const query = canonicalQuery(params);
    const canonicalRequest = [
      "PUT",
      uri,
      query,
      canonicalHeaders,
      signedHeaderList,
      UNSIGNED_PAYLOAD,
    ].join("\n");
    const stringToSign = [
      "AWS4-HMAC-SHA256",
      amzDate,
      scope,
      sha256Hex(canonicalRequest),
    ].join("\n");
    const signature = createHmac(
      "sha256",
      signingKey(this.secretAccessKey, dateStamp, this.region),
    )
      .update(stringToSign)
      .digest("hex");
    return `${this.endpoint.origin}${uri}?${query}&X-Amz-Signature=${signature}`;
  }

  async head(key: string): Promise<R2Head | null> {
    const response = await this.request("HEAD", key);
    if (response.status === 404) return null;
    if (!response.ok)
      throw new Error(`R2 HEAD ${key} failed with status ${response.status}`);
    const length = Number(response.headers.get("content-length") ?? 0);
    return {
      size: Number.isFinite(length) ? length : 0,
      contentType: response.headers.get("content-type"),
      etag: response.headers.get("etag"),
    };
  }

  async get(
    key: string,
    range?: { start: number; end?: number },
    signal?: AbortSignal,
  ): Promise<R2Object | null> {
    const headers: Record<string, string> = {};
    if (range) headers.range = `bytes=${range.start}-${range.end ?? ""}`;
    const response = await this.request("GET", key, {
      headers,
      ...(signal ? { signal } : {}),
    });
    if (response.status === 404) {
      await response.body?.cancel();
      return null;
    }
    if (response.status === 416) {
      await response.body?.cancel();
      return {
        body: new ReadableStream<Uint8Array>({
          start(controller) {
            controller.close();
          },
        }),
        size: 0,
        contentType: null,
        etag: null,
        status: 416,
        contentRange: response.headers.get("content-range"),
      };
    }
    if (!response.ok) {
      await response.body?.cancel();
      throw new Error(`R2 GET ${key} failed with status ${response.status}`);
    }
    const rawLength = response.headers.get("content-length");
    const parsedLength = rawLength !== null ? Number(rawLength) : null;
    return {
      body:
        response.body ??
        new ReadableStream<Uint8Array>({
          start(controller) {
            controller.close();
          },
        }),
      size:
        parsedLength !== null && Number.isFinite(parsedLength)
          ? parsedLength
          : null,
      contentType: response.headers.get("content-type"),
      etag: response.headers.get("etag"),
      status: response.status,
      contentRange: response.headers.get("content-range"),
    };
  }

  async put(
    key: string,
    body: Uint8Array,
    options: R2PutOptions = {},
  ): Promise<void> {
    const headers: Record<string, string> = {
      "content-length": String(body.byteLength),
    };
    if (options.contentType) headers["content-type"] = options.contentType;
    if (options.cacheControl) headers["cache-control"] = options.cacheControl;
    if (options.contentDisposition)
      headers["content-disposition"] = options.contentDisposition;
    if (this.kmsKeyId) {
      headers["x-amz-server-side-encryption"] = "aws:kms";
      headers["x-amz-server-side-encryption-aws-kms-key-id"] = this.kmsKeyId;
    }
    const response = await this.request("PUT", key, { headers, body });
    if (!response.ok) {
      const detail = await response.text().catch(() => "");
      throw new Error(
        `R2 PUT ${key} failed with status ${response.status}${detail ? `: ${detail.slice(0, 200)}` : ""}`,
      );
    }
  }

  async delete(key: string): Promise<void> {
    const response = await this.request("DELETE", key);
    if (response.status === 404) return;
    if (!response.ok) {
      const detail = await response.text().catch(() => "");
      throw new Error(
        `R2 DELETE ${key} failed with status ${response.status}${detail ? `: ${detail.slice(0, 200)}` : ""}`,
      );
    }
  }

  async deleteMany(keys: readonly string[]): Promise<void> {
    for (let i = 0; i < keys.length; i += DELETE_BATCH) {
      await Promise.all(
        keys.slice(i, i + DELETE_BATCH).map((key) => this.delete(key)),
      );
    }
  }

  async list(prefix: string): Promise<R2ListedObject[]> {
    const all: R2ListedObject[] = [];
    let token: string | null = null;
    for (;;) {
      const queryParams: Array<[string, string]> = [
        ["list-type", "2"],
        ["prefix", prefix],
      ];
      if (token) queryParams.push(["continuation-token", token]);
      const response = await this.request("GET", undefined, { queryParams });
      if (!response.ok) {
        const detail = await response.text().catch(() => "");
        throw new Error(
          `R2 LIST ${prefix} failed with status ${response.status}${detail ? `: ${detail.slice(0, 200)}` : ""}`,
        );
      }
      const page = parseListXml(await response.text());
      all.push(...page.objects);
      if (!page.nextToken) break;
      token = page.nextToken;
    }
    return all;
  }
}

/**
 * Instantiates an R2Client, resolving initial AWS IAM role credentials when
 * `settings.useIamCredentials` is set (ECS task role, EKS IRSA, EC2 IMDSv2).
 * Returns null if IAM credentials are unavailable and `required` is false.
 */
export async function createR2Client(
  settings: R2Settings,
  options: Omit<AwsCredentialProviderOptions, "now"> & {
    required?: boolean;
    onWarn?: (message: string) => void;
    now?: () => Date;
  } = {},
): Promise<R2Client | null> {
  if (!settings.useIamCredentials) {
    return new R2Client(settings, {
      ...(options.fetchImpl ? { fetch: options.fetchImpl } : {}),
      ...(options.now ? { now: options.now } : {}),
    });
  }
  const { now: nowDate, ...credOptions } = options;
  const credentialsProvider = createAwsCredentialCache({
    ...credOptions,
    ...(nowDate ? { now: () => nowDate().getTime() } : {}),
    ...(settings.region && settings.region !== DEFAULT_REGION
      ? { region: settings.region }
      : {}),
  });
  const initial = await credentialsProvider();
  if (!initial) {
    if (options.required === false) {
      options.onWarn?.(
        "S3_BUCKET is configured for IAM role auth, but no AWS credentials could be loaded; disabling S3 storage",
      );
      return null;
    }
    throw new Error(
      "The API cannot start: S3_BUCKET is configured without static credentials, and no AWS credentials could be loaded from environment, ECS task role, EKS IRSA, or EC2 IMDSv2.",
    );
  }
  return new R2Client(
    {
      ...settings,
      accessKeyId: initial.accessKeyId,
      secretAccessKey: initial.secretAccessKey,
      sessionToken: initial.sessionToken ?? null,
    },
    {
      ...(options.fetchImpl ? { fetch: options.fetchImpl } : {}),
      ...(options.now ? { now: options.now } : {}),
      credentialsProvider,
    },
  );
}
