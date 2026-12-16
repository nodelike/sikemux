import { describe, expect, it } from "vitest";

import { isTelemetryDisabled } from "../src/sentry.ts";
import { DEFAULT_REGION, R2Client, readR2Settings } from "../src/storage/r2.ts";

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

  it("rejects an invalid S3_REGION value", () => {
    const problems: string[] = [];
    readR2Settings(
      {
        S3_REGION: "us east 1!",
        S3_ENDPOINT: "https://s3.us-east-1.amazonaws.com",
        S3_BUCKET: "corp-sikemux",
        S3_ACCESS_KEY_ID: "ak",
        S3_SECRET_ACCESS_KEY: "sk",
      },
      problems,
    );
    expect(problems).toContain(
      "S3_REGION / R2_REGION is not a valid region name",
    );
  });
});

describe("R2Client SigV4 region & STS signing", () => {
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

  it("falls back to auto region when region is omitted", () => {
    const client = new R2Client(
      {
        endpoint: "https://example.r2.cloudflarestorage.com",
        bucket: "r2-bucket",
        accessKeyId: "ak",
        secretAccessKey: "sk",
        publicOrigin: null,
      },
      { now: fixedNow },
    );
    const getUrl = new URL(client.presignGet("a.txt"));
    expect(getUrl.searchParams.get("X-Amz-Credential")).toBe(
      "ak/20260401/auto/s3/aws4_request",
    );
    expect(getUrl.searchParams.has("X-Amz-Security-Token")).toBe(false);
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
