import { describe, expect, it } from "vitest";

import { isTelemetryDisabled } from "../src/sentry.ts";
import {
  createAwsCredentialCache,
  resolveAwsCredentials,
} from "../src/storage/aws-credentials.ts";
import {
  createR2Client,
  DEFAULT_REGION,
  R2Client,
  readR2Settings,
} from "../src/storage/r2.ts";

describe("readR2Settings", () => {
  it("defaults region to auto for Cloudflare R2", () => {
    const problems: string[] = [];
    const settings = readR2Settings(
      {
        R2_ACCOUNT_ID: "a".repeat(32),
        R2_BUCKET: "sikemux-blobs",
        R2_ACCESS_KEY_ID: "ak-test",
        R2_SECRET_ACCESS_KEY: "sk-test",
      },
      problems,
    );
    expect(problems).toEqual([]);
    expect(settings).toEqual({
      endpoint: `https://${"a".repeat(32)}.r2.cloudflarestorage.com`,
      bucket: "sikemux-blobs",
      region: DEFAULT_REGION,
      accessKeyId: "ak-test",
      secretAccessKey: "sk-test",
      sessionToken: null,
      publicOrigin: null,
    });
  });

  it("supports standard AWS S3 env vars, region-derived endpoint, and STS session token", () => {
    const problems: string[] = [];
    const settings = readR2Settings(
      {
        S3_REGION: "us-east-1",
        S3_BUCKET: "corp-sikemux",
        S3_ACCESS_KEY_ID: "ASIAEXAMPLE",
        S3_SECRET_ACCESS_KEY: "secret-key",
        S3_SESSION_TOKEN: "sts-session-token",
      },
      problems,
    );
    expect(problems).toEqual([]);
    expect(settings).toEqual({
      endpoint: "https://s3.us-east-1.amazonaws.com",
      bucket: "corp-sikemux",
      region: "us-east-1",
      accessKeyId: "ASIAEXAMPLE",
      secretAccessKey: "secret-key",
      sessionToken: "sts-session-token",
      publicOrigin: null,
    });
  });

  it("allows keyless AWS IAM mode with S3_BUCKET + S3_REGION + S3_KMS_KEY_ID", () => {
    const problems: string[] = [];
    const settings = readR2Settings(
      {
        S3_REGION: "ap-south-1",
        S3_BUCKET: "swishx-sikemux-artifacts",
        S3_KMS_KEY_ID:
          "arn:aws:kms:ap-south-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab",
      },
      problems,
    );
    expect(problems).toEqual([]);
    expect(settings).toEqual({
      endpoint: "https://s3.ap-south-1.amazonaws.com",
      bucket: "swishx-sikemux-artifacts",
      region: "ap-south-1",
      accessKeyId: "",
      secretAccessKey: "",
      sessionToken: null,
      publicOrigin: null,
      kmsKeyId:
        "arn:aws:kms:ap-south-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab",
      useIamCredentials: true,
    });
  });

  it("ignores standalone S3_REGION / AWS_ACCESS_KEY_ID when no bucket or endpoint is set", () => {
    const problems: string[] = [];
    expect(
      readR2Settings(
        {
          S3_REGION: "us-east-1",
          AWS_ACCESS_KEY_ID: "AKIA_UNRELATED",
          AWS_SECRET_ACCESS_KEY: "secret-unrelated",
        },
        problems,
      ),
    ).toBeNull();
    expect(problems).toEqual([]);
  });

  it("falls back to AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY when S3_BUCKET is set", () => {
    const problems: string[] = [];
    const settings = readR2Settings(
      {
        S3_REGION: "us-west-2",
        S3_BUCKET: "corp-bucket",
        AWS_ACCESS_KEY_ID: "ASIA_ENV",
        AWS_SECRET_ACCESS_KEY: "secret-env",
        AWS_SESSION_TOKEN: "tok-env",
        S3_DIRECT_READS: "true",
      },
      problems,
    );
    expect(problems).toEqual([]);
    expect(settings).toEqual({
      endpoint: "https://s3.us-west-2.amazonaws.com",
      bucket: "corp-bucket",
      region: "us-west-2",
      accessKeyId: "ASIA_ENV",
      secretAccessKey: "secret-env",
      sessionToken: "tok-env",
      publicOrigin: null,
      directBrowserReads: true,
    });
  });

  it("rejects an invalid S3_REGION or S3_KMS_KEY_ID value", () => {
    const problems: string[] = [];
    readR2Settings(
      {
        S3_REGION: "us east 1!",
        S3_ENDPOINT: "https://s3.us-east-1.amazonaws.com",
        S3_BUCKET: "corp-sikemux",
        S3_ACCESS_KEY_ID: "ak",
        S3_SECRET_ACCESS_KEY: "sk",
        S3_KMS_KEY_ID: "bad key id",
      },
      problems,
    );
    expect(problems).toContain(
      "S3_REGION / R2_REGION is not a valid region name",
    );
    expect(problems).toContain(
      "S3_KMS_KEY_ID must not contain whitespace or control chars",
    );
  });
});

describe("R2Client SigV4 region, STS, KMS, and IAM credentials", () => {
  const fixedNow = () => new Date("2026-04-01T12:00:00.000Z");

  it("signs Authorization, presignGet, and presignPut with configured region and session token", async () => {
    const seen: Array<{ url: string; headers: Record<string, string> }> = [];
    const client = new R2Client(
      {
        endpoint: "https://s3.eu-west-1.amazonaws.com",
        bucket: "my-bucket",
        region: "eu-west-1",
        accessKeyId: "ASIATEST",
        secretAccessKey: "secret-test",
        sessionToken: "tok+123/abc=",
        publicOrigin: null,
      },
      {
        now: fixedNow,
        fetch: async (input, init) => {
          seen.push({
            url: String(input),
            headers: (init?.headers ?? {}) as Record<string, string>,
          });
          return new Response(null, { status: 200 });
        },
      },
    );

    expect(client.directBrowserReads).toBe(false);

    await client.head("folder/object.bin");
    expect(seen).toHaveLength(1);
    expect(seen[0]?.headers.authorization).toContain(
      "Credential=ASIATEST/20260401/eu-west-1/s3/aws4_request",
    );
    expect(seen[0]?.headers.authorization).toContain("x-amz-security-token");
    expect(seen[0]?.headers["x-amz-security-token"]).toBe("tok+123/abc=");

    const getUrl = new URL(client.presignGet("folder/object.bin"));
    expect(getUrl.searchParams.get("X-Amz-Credential")).toBe(
      "ASIATEST/20260401/eu-west-1/s3/aws4_request",
    );
    expect(getUrl.searchParams.get("X-Amz-Security-Token")).toBe(
      "tok+123/abc=",
    );

    const putUrl = new URL(
      client.presignPut("folder/object.bin", { contentLength: 42 }),
    );
    expect(putUrl.searchParams.get("X-Amz-Credential")).toBe(
      "ASIATEST/20260401/eu-west-1/s3/aws4_request",
    );
    expect(putUrl.searchParams.get("X-Amz-Security-Token")).toBe(
      "tok+123/abc=",
    );
  });

  it("sends signed SSE-KMS headers on put() without breaking presignPut() signed headers", async () => {
    const seen: Array<{ method: string; headers: Record<string, string> }> = [];
    const kmsKeyId = "arn:aws:kms:ap-south-1:123456789012:key/test-key";
    const client = new R2Client(
      {
        endpoint: "https://s3.ap-south-1.amazonaws.com",
        bucket: "swishx-artifacts",
        region: "ap-south-1",
        accessKeyId: "ASIATEST",
        secretAccessKey: "secret-test",
        sessionToken: null,
        publicOrigin: null,
        kmsKeyId,
      },
      {
        now: fixedNow,
        fetch: async (_input, init) => {
          seen.push({
            method: init?.method ?? "GET",
            headers: (init?.headers ?? {}) as Record<string, string>,
          });
          return new Response(null, { status: 200 });
        },
      },
    );

    await client.put("pages/test", new Uint8Array([1, 2, 3]), {
      contentType: "text/plain; charset=utf-8",
    });
    expect(seen).toHaveLength(1);
    expect(seen[0]?.headers["x-amz-server-side-encryption"]).toBe("aws:kms");
    expect(
      seen[0]?.headers["x-amz-server-side-encryption-aws-kms-key-id"],
    ).toBe(kmsKeyId);
    expect(seen[0]?.headers.authorization).toContain(
      "x-amz-server-side-encryption;x-amz-server-side-encryption-aws-kms-key-id",
    );

    const putUrl = new URL(
      client.presignPut("pages/test", {
        contentLength: 3,
        contentType: "text/plain; charset=utf-8",
      }),
    );
    expect(putUrl.searchParams.get("X-Amz-SignedHeaders")).toBe(
      "content-length;content-type;host",
    );
  });

  it("defaults directBrowserReads to true on Cloudflare R2 and false on AWS S3", () => {
    const r2 = new R2Client(
      {
        endpoint: "https://example.r2.cloudflarestorage.com",
        bucket: "r2-bucket",
        accessKeyId: "ak",
        secretAccessKey: "sk",
        publicOrigin: null,
      },
      { now: fixedNow },
    );
    expect(r2.directBrowserReads).toBe(true);
    const getUrl = new URL(r2.presignGet("a.txt"));
    expect(getUrl.searchParams.get("X-Amz-Credential")).toBe(
      "ak/20260401/auto/s3/aws4_request",
    );
    expect(getUrl.searchParams.has("X-Amz-Security-Token")).toBe(false);

    const s3 = new R2Client({
      endpoint: "https://s3.us-east-1.amazonaws.com",
      bucket: "s3-bucket",
      region: "us-east-1",
      accessKeyId: "ak",
      secretAccessKey: "sk",
      publicOrigin: null,
    });
    expect(s3.directBrowserReads).toBe(false);

    const s3Direct = new R2Client({
      endpoint: "https://s3.us-east-1.amazonaws.com",
      bucket: "s3-bucket",
      region: "us-east-1",
      accessKeyId: "ak",
      secretAccessKey: "sk",
      publicOrigin: null,
      directBrowserReads: true,
    });
    expect(s3Direct.directBrowserReads).toBe(true);
  });

  it("resolves ECS container credentials and retries once on ExpiredToken", async () => {
    let ecsCalls = 0;
    const s3Tokens: string[] = [];
    const env = {
      AWS_CONTAINER_CREDENTIALS_RELATIVE_URI: "/v2/credentials/task-123",
      AWS_CONTAINER_AUTHORIZATION_TOKEN: "ecs-auth-secret",
    };

    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const headers = (init?.headers ?? {}) as Record<string, string>;
      if (url === "http://169.254.170.2/v2/credentials/task-123") {
        expect(headers.authorization).toBe("ecs-auth-secret");
        ecsCalls += 1;
        return new Response(
          JSON.stringify({
            AccessKeyId: `ASIA_ECS_${ecsCalls}`,
            SecretAccessKey: `secret_${ecsCalls}`,
            Token: `tok_${ecsCalls}`,
            Expiration: "2099-01-01T00:00:00Z",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (url.startsWith("https://s3.ap-south-1.amazonaws.com/")) {
        const tok = headers["x-amz-security-token"] ?? "";
        s3Tokens.push(tok);
        if (s3Tokens.length === 1) {
          return new Response(
            "<Error><Code>ExpiredToken</Code><Message>expired</Message></Error>",
            { status: 400 },
          );
        }
        return new Response(null, { status: 200 });
      }
      return new Response("unexpected", { status: 404 });
    };

    const client = await createR2Client(
      {
        endpoint: "https://s3.ap-south-1.amazonaws.com",
        bucket: "swishx-artifacts",
        region: "ap-south-1",
        accessKeyId: "",
        secretAccessKey: "",
        sessionToken: null,
        publicOrigin: null,
        useIamCredentials: true,
      },
      { env, fetchImpl: mockFetch, now: fixedNow },
    );

    expect(client).not.toBeNull();
    if (!client) throw new Error("expected R2Client");
    expect(client.hasDynamicCredentials).toBe(true);
    expect(ecsCalls).toBe(1);

    await client.head("pages/abc");
    expect(ecsCalls).toBe(2);
    expect(s3Tokens).toEqual(["tok_1", "tok_2"]);
  });

  it("falls back to IMDSv2 when env and ECS credentials are absent", async () => {
    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const headers = (init?.headers ?? {}) as Record<string, string>;
      if (url === "http://169.254.169.254/latest/api/token") {
        expect(init?.method).toBe("PUT");
        expect(headers["x-aws-ec2-metadata-token-ttl-seconds"]).toBe("21600");
        return new Response("imds-token", { status: 200 });
      }
      if (
        url ===
        "http://169.254.169.254/latest/meta-data/iam/security-credentials/"
      ) {
        expect(headers["x-aws-ec2-metadata-token"]).toBe("imds-token");
        return new Response("sikemux-ec2-role", { status: 200 });
      }
      if (
        url ===
        "http://169.254.169.254/latest/meta-data/iam/security-credentials/sikemux-ec2-role"
      ) {
        expect(headers["x-aws-ec2-metadata-token"]).toBe("imds-token");
        return new Response(
          JSON.stringify({
            AccessKeyId: "ASIA_IMDS",
            SecretAccessKey: "secret-imds",
            Token: "tok-imds",
            Expiration: "2099-01-01T00:00:00Z",
          }),
          { status: 200 },
        );
      }
      return new Response("not found", { status: 404 });
    };

    const creds = await resolveAwsCredentials({
      env: {},
      fetchImpl: mockFetch,
    });
    expect(creds).toMatchObject({
      accessKeyId: "ASIA_IMDS",
      secretAccessKey: "secret-imds",
      sessionToken: "tok-imds",
      source: "imds",
    });

    const cache = createAwsCredentialCache({
      env: { AWS_EC2_METADATA_DISABLED: "true" },
      fetchImpl: mockFetch,
    });
    expect(await cache()).toBeNull();
  });

  it("coalesces concurrent ExpiredToken retries into a single IAM refresh with zero failures", async () => {
    const deferred = () => {
      let resolve = () => {};
      const promise = new Promise<undefined>((res) => {
        resolve = () => res(undefined);
      });
      return { promise, resolve };
    };
    let ecsCalls = 0;
    const refreshStarted = deferred();
    const refreshGate = deferred();
    const laggingS3Gate = deferred();
    const env = {
      AWS_CONTAINER_CREDENTIALS_RELATIVE_URI: "/v2/credentials/task-race",
    };

    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const headers = (init?.headers ?? {}) as Record<string, string>;
      if (url === "http://169.254.170.2/v2/credentials/task-race") {
        expect(init?.redirect).toBe("error");
        ecsCalls += 1;
        const callNum = ecsCalls;
        if (callNum === 2) {
          refreshStarted.resolve();
          await refreshGate.promise;
        }
        return new Response(
          JSON.stringify({
            AccessKeyId: `ASIA_RACE_${callNum}`,
            SecretAccessKey: `secret_${callNum}`,
            Token: `tok_${callNum}`,
            Expiration: "2099-01-01T00:00:00Z",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (url.startsWith("https://s3.ap-south-1.amazonaws.com/")) {
        const tok = headers["x-amz-security-token"] ?? "";
        if (tok === "tok_1") {
          if (url.endsWith("/pages/asset-lagging")) {
            await laggingS3Gate.promise;
          }
          return new Response(
            "<Error><Code>ExpiredToken</Code><Message>expired</Message></Error>",
            { status: 400 },
          );
        }
        expect(tok).toBe("tok_2");
        return new Response(`ok:${url.split("/").pop()}`, {
          status: 206,
          headers: { "content-range": "bytes 0-9/100" },
        });
      }
      return new Response("unexpected", { status: 404 });
    };

    const client = await createR2Client(
      {
        endpoint: "https://s3.ap-south-1.amazonaws.com",
        bucket: "swishx-artifacts",
        region: "ap-south-1",
        accessKeyId: "",
        secretAccessKey: "",
        sessionToken: null,
        publicOrigin: null,
        useIamCredentials: true,
      },
      { env, fetchImpl: mockFetch, now: fixedNow },
    );
    expect(client).not.toBeNull();
    if (!client) throw new Error("expected R2Client");
    expect(ecsCalls).toBe(1);

    const concurrent = Array.from({ length: 6 }, (_, i) =>
      client.get(`pages/asset-${i}`, { start: 0, end: 9 }),
    );
    const lagging = client.get("pages/asset-lagging", { start: 0, end: 9 });

    // Wait until the single forced refresh is in-flight while all 6 concurrent requests
    // have hit ExpiredToken, then let it resolve.
    await refreshStarted.promise;
    await Promise.resolve();
    refreshGate.resolve();

    const results = await Promise.all(concurrent);
    expect(results).toHaveLength(6);
    for (const [i, obj] of results.entries()) {
      expect(obj?.status).toBe(206);
      const text = await new Response(obj?.body).text();
      expect(text).toBe(`ok:asset-${i}`);
    }

    // Now release the lagging request whose stale tok_1 ExpiredToken arrives AFTER
    // tok_2 is already active: it must retry with tok_2 without triggering a 3rd ECS fetch.
    laggingS3Gate.resolve();
    const laggingObj = await lagging;
    expect(laggingObj?.status).toBe(206);
    expect(await new Response(laggingObj?.body).text()).toBe(
      "ok:asset-lagging",
    );
    expect(ecsCalls).toBe(2);
  });

  it("keeps createAwsCredentialCache deduplication intact when invalidated mid-flight", async () => {
    let calls = 0;
    const resolvers: Array<() => void> = [];
    const cache = createAwsCredentialCache({
      provider: () => {
        calls += 1;
        const call = calls;
        return new Promise((resolve) => {
          resolvers.push(() =>
            resolve({
              accessKeyId: `ASIA_${call}`,
              secretAccessKey: `sec_${call}`,
              sessionToken: `tok_${call}`,
              expiresAtMs: Date.now() + 3_600_000,
              source: "ecs",
            }),
          );
        });
      },
    });

    const first = cache();
    expect(calls).toBe(1);

    cache.invalidate();
    const second = cache();
    const third = cache();
    expect(calls).toBe(2);

    // First (invalidated) fetch finishes before the second fetch:
    // it must await the newer in-flight fetch and must not clear its inflight slot.
    resolvers[0]?.();
    await Promise.resolve();

    const fourth = cache();
    expect(calls).toBe(2);

    resolvers[1]?.();
    const [r1, r2, r3, r4] = await Promise.all([first, second, third, fourth]);
    expect(r1?.sessionToken).toBe("tok_2");
    expect(r2?.sessionToken).toBe("tok_2");
    expect(r3?.sessionToken).toBe("tok_2");
    expect(r4?.sessionToken).toBe("tok_2");
  });
});

describe("isTelemetryDisabled", () => {
  it("recognizes TELEMETRY_DISABLED, DO_NOT_TRACK, and SIKEMUX_TELEMETRY=off", () => {
    expect(isTelemetryDisabled({})).toBe(false);
    expect(isTelemetryDisabled({ TELEMETRY_DISABLED: "1" })).toBe(true);
    expect(isTelemetryDisabled({ TELEMETRY_DISABLED: "true" })).toBe(true);
    expect(isTelemetryDisabled({ TELEMETRY_DISABLED: "0" })).toBe(false);
    expect(isTelemetryDisabled({ DO_NOT_TRACK: "1" })).toBe(true);
    expect(isTelemetryDisabled({ DO_NOT_TRACK: "0" })).toBe(false);
    expect(isTelemetryDisabled({ SIKEMUX_TELEMETRY: "off" })).toBe(true);
    expect(isTelemetryDisabled({ SIKEMUX_TELEMETRY: "false" })).toBe(true);
    expect(isTelemetryDisabled({ SIKEMUX_TELEMETRY: "on" })).toBe(false);
  });
});
