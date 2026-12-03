import { createHash, createHmac } from "node:crypto";

import { settingsFrom } from "../env.ts";

const REGION = "auto";
const SERVICE = "s3";
const UNSIGNED_PAYLOAD = "UNSIGNED-PAYLOAD";
const DELETE_BATCH = 16;

export interface R2Settings {
  endpoint: string;
  bucket: string;
  accessKeyId: string;
  secretAccessKey: string;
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

function signingKey(secretAccessKey: string, dateStamp: string): Buffer {
  const kDate = hmac(`AWS4${secretAccessKey}`, dateStamp);
  const kRegion = hmac(kDate, REGION);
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

/**
 * Reads Cloudflare R2 settings from the environment; returns null when none are set.
 * Accepts either R2_ENDPOINT directly or R2_ACCOUNT_ID (defaulting to Cloudflare's global R2 endpoint).
 */
export function readR2Settings(
  env: NodeJS.ProcessEnv,
  problems: string[],
): R2Settings | null {
  const { optional } = settingsFrom(env, problems);
  const bucket = optional("R2_BUCKET") ?? null;
  const accessKeyId = optional("R2_ACCESS_KEY_ID") ?? null;
  const secretAccessKey = optional("R2_SECRET_ACCESS_KEY") ?? null;
  const accountId = optional("R2_ACCOUNT_ID") ?? null;
  const rawEndpoint = optional("R2_ENDPOINT") ?? null;
  const publicOrigin = optional("R2_PUBLIC_ORIGIN") ?? null;

  const anySet =
    bucket !== null ||
    accessKeyId !== null ||
    secretAccessKey !== null ||
    accountId !== null ||
    rawEndpoint !== null ||
    publicOrigin !== null;
  if (!anySet) return null;

  if (!bucket) problems.push("R2_BUCKET is not set");
  if (!accessKeyId) problems.push("R2_ACCESS_KEY_ID is not set");
  if (!secretAccessKey) problems.push("R2_SECRET_ACCESS_KEY is not set");
  if (!rawEndpoint && !accountId)
    problems.push(
      "R2_ACCOUNT_ID or R2_ENDPOINT is required when R2 is configured",
    );
  if (accountId && !/^[0-9a-f]{32}$/i.test(accountId))
    problems.push("R2_ACCOUNT_ID is not a 32-character Cloudflare account id");

  const endpoint =
    rawEndpoint ??
    (accountId ? `https://${accountId}.r2.cloudflarestorage.com` : "");
  if (rawEndpoint) {
    const parsed = URL.parse(rawEndpoint);
    if (
      !parsed ||
      (parsed.protocol !== "https:" && parsed.protocol !== "http:") ||
      rawEndpoint.endsWith("/")
    )
      problems.push(
        "R2_ENDPOINT is not an http(s) URL without a trailing slash",
      );
  }

  if (publicOrigin !== null) {
    const parsed = URL.parse(publicOrigin);
    if (
      !parsed ||
      (parsed.protocol !== "https:" && parsed.protocol !== "http:") ||
      parsed.origin !== publicOrigin
    )
      problems.push(
        "R2_PUBLIC_ORIGIN is not an origin like https://assets.sikemux.com",
      );
  }

  if (!bucket || !accessKeyId || !secretAccessKey || !endpoint) return null;
  return {
    endpoint,
    bucket,
    accessKeyId,
    secretAccessKey,
    publicOrigin,
  };
}

/**
 * Minimal AWS Signature V4 client for Cloudflare R2 (path-style S3 API).
 * Zero external SDK dependencies; supports streaming reads, verified PUTs, listing, and presigned GET URLs.
 */
export class R2Client {
  readonly bucket: string;
  readonly publicOrigin: string | null;
  private readonly endpoint: URL;
  private readonly basePath: string;
  private readonly accessKeyId: string;
  private readonly secretAccessKey: string;
  private readonly fetchImpl: typeof fetch;
  private readonly now: () => Date;

  constructor(
    settings: R2Settings,
    options: { fetch?: typeof fetch; now?: () => Date } = {},
  ) {
    this.endpoint = new URL(settings.endpoint);
    this.basePath = this.endpoint.pathname.replace(/\/+$/, "");
    this.bucket = settings.bucket;
    this.accessKeyId = settings.accessKeyId;
    this.secretAccessKey = settings.secretAccessKey;
    this.publicOrigin = settings.publicOrigin;
    this.fetchImpl = options.fetch ?? fetch;
    this.now = options.now ?? (() => new Date());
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
    const scope = `${dateStamp}/${REGION}/${SERVICE}/aws4_request`;
    const stringToSign = [
      "AWS4-HMAC-SHA256",
      amzDate,
      scope,
      sha256Hex(canonicalRequest),
    ].join("\n");
    const signature = createHmac(
      "sha256",
      signingKey(this.secretAccessKey, dateStamp),
    )
      .update(stringToSign)
      .digest("hex");

    const outgoing: Record<string, string> = {
      authorization: `AWS4-HMAC-SHA256 Credential=${this.accessKeyId}/${scope}, SignedHeaders=${signedHeaderList}, Signature=${signature}`,
      "x-amz-content-sha256": payloadHash,
      "x-amz-date": amzDate,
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
    }: {
      queryParams?: ReadonlyArray<readonly [string, string]>;
      headers?: Record<string, string>;
      body?: Uint8Array;
    } = {},
  ): Promise<Response> {
    const uri = this.canonicalUri(key);
    const query = canonicalQuery(queryParams);
    const payloadHash = body ? sha256Hex(body) : sha256Hex("");
    const signed = this.signedHeaders(method, uri, query, headers, payloadHash);
    const url = `${this.endpoint.origin}${uri}${query ? `?${query}` : ""}`;
    return this.fetchImpl(url, {
      method,
      headers: signed,
      ...(body ? { body: new Uint8Array(body) } : {}),
    });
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
    const scope = `${dateStamp}/${REGION}/${SERVICE}/aws4_request`;
    const uri = this.canonicalUri(key);
    const params: Array<[string, string]> = [
      ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
      ["X-Amz-Credential", `${this.accessKeyId}/${scope}`],
      ["X-Amz-Date", amzDate],
      ["X-Amz-Expires", String(expiresSeconds)],
      ["X-Amz-SignedHeaders", "host"],
    ];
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
      signingKey(this.secretAccessKey, dateStamp),
    )
      .update(stringToSign)
      .digest("hex");
    return `${this.endpoint.origin}${uri}?${query}&X-Amz-Signature=${signature}`;
  }

  /** Synchronously signs a time-limited PUT URL pointing straight at R2. */
  presignPut(key: string, options: R2PresignPutOptions = {}): string {
    const expiresSeconds = Math.max(
      1,
      Math.min(604_800, Math.round(options.expiresSeconds ?? 900)),
    );
    const { amzDate, dateStamp } = amzTimestamps(this.now());
    const scope = `${dateStamp}/${REGION}/${SERVICE}/aws4_request`;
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
      signingKey(this.secretAccessKey, dateStamp),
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
    range?: { start: number; end: number },
  ): Promise<R2Object | null> {
    const headers: Record<string, string> = {};
    if (range) headers.range = `bytes=${range.start}-${range.end}`;
    const response = await this.request("GET", key, { headers });
    if (response.status === 404) {
      await response.body?.cancel();
      return null;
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
