import { createPrivateKey, type KeyObject } from "node:crypto";
import { readFileSync } from "node:fs";
import type { BugReportArea, BugReportRequest } from "@sikemux/protocol";
import { SignJWT } from "jose";

import { settingsFrom } from "../env.ts";
import { ApiFailure } from "../http.ts";
import type { Logger } from "../log.ts";

const DEFAULT_BUG_REPO = "nodelike/sikemux";
const DEFAULT_GITHUB_API_BASE = "https://api.github.com";
const GITHUB_API_VERSION = "2022-11-28";
const GITHUB_USER_AGENT = "sikemux-bug-bot/1";
const REQUEST_TIMEOUT_MS = 15_000;
/** Refresh cached 1-hour installation tokens 5 minutes before expiry. */
const TOKEN_REFRESH_MARGIN_MS = 5 * 60_000;
/** Space issue creation requests at least 1s apart to stay clear of GitHub secondary rate limits. */
const DEFAULT_ISSUE_SPACING_MS = 1_000;

const REPO_PATTERN = /^([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+)$/;
const NUMERIC_ID = /^\d+$/;
const GITHUB_HANDLE = /^@?([A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?)$/;

export const BUG_REPORT_AREAS: readonly BugReportArea[] = [
  "chat",
  "terminal",
  "browser",
  "mobile",
  "updates",
  "sync",
  "plugins",
  "other",
];

const ALLOWLISTED_AREAS = new Set<string>(BUG_REPORT_AREAS);
const ALLOWLISTED_CHANNELS = new Set<string>(["dev", "nightly", "stable"]);

/**
 * Exact `<...>` redaction tokens emitted by `crates/sikemux-core/src/server/bug_scrub.rs`
 * and `crates/sikemux-core/src/server/pii_scrub.rs`.
 */
export const SCRUBBER_TOKENS = [
  "<branch>",
  "<email>",
  "<home>",
  "<host>",
  "<phone>",
  "<pii-redacted>",
  "<private-key>",
  "<redacted>",
  "<repo>",
  "<token>",
  "<user>",
  "<workspace>",
] as const;

const CANONICAL_SCRUBBER_TOKENS = new Set<string>(SCRUBBER_TOKENS);
const CANONICAL_SCRUBBER_TOKEN_RUN = new RegExp(
  `(?:${SCRUBBER_TOKENS.join("|")})+`,
  "g",
);

export interface BugBotSettings {
  appId: string;
  installationId: string;
  privateKey: KeyObject;
  owner: string;
  repo: string;
}

export interface FiledIssue {
  issueNumber: number;
  issueUrl: string;
}

export interface BugBot {
  fileIssue(
    report: BugReportRequest,
    options: {
      verifiedCreditHandle?: string | undefined;
      log: Logger;
    },
  ): Promise<FiledIssue>;
}

type Fetch = (
  input: string | URL | Request,
  init?: RequestInit,
) => Promise<Response>;

function decodePemKey(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.includes("-----BEGIN ")) {
    return trimmed.replace(/\\n/g, "\n");
  }
  const decoded = Buffer.from(trimmed, "base64").toString("utf8").trim();
  if (decoded.includes("-----BEGIN ")) {
    return decoded;
  }
  return trimmed;
}

function parseRsaPrivateKey(pem: string): KeyObject {
  let key: KeyObject;
  try {
    key = createPrivateKey(pem);
  } catch {
    throw new Error("is not a valid PEM private key");
  }
  if (key.asymmetricKeyType !== "rsa") {
    throw new Error("is not an RSA private key, as GitHub App keys are");
  }
  return key;
}

/**
 * Reads GitHub App settings for `sikemux-bot`. Returns null when none of the bot env vars are set
 * so the API boots normally and returns 503 only when someone tries to file a bug.
 */
export function readBugBotSettings(
  env: NodeJS.ProcessEnv,
  problems: string[],
): BugBotSettings | null {
  const { optional } = settingsFrom(env, problems);
  const appId = optional("SIKEMUX_BUG_BOT_APP_ID");
  const installationId = optional("SIKEMUX_BUG_BOT_INSTALLATION_ID");
  const inlineKey = optional("SIKEMUX_BUG_BOT_PRIVATE_KEY");
  const keyFile = optional("SIKEMUX_BUG_BOT_PRIVATE_KEY_FILE");
  const rawRepo = optional("SIKEMUX_BUG_REPO") ?? DEFAULT_BUG_REPO;

  if (!appId && !installationId && !inlineKey && !keyFile) {
    return null;
  }

  const before = problems.length;
  if (!appId) {
    problems.push("SIKEMUX_BUG_BOT_APP_ID is not set");
  } else if (!NUMERIC_ID.test(appId)) {
    problems.push("SIKEMUX_BUG_BOT_APP_ID is not a numeric GitHub App id");
  }

  if (!installationId) {
    problems.push("SIKEMUX_BUG_BOT_INSTALLATION_ID is not set");
  } else if (!NUMERIC_ID.test(installationId)) {
    problems.push(
      "SIKEMUX_BUG_BOT_INSTALLATION_ID is not a numeric installation id",
    );
  }

  const repoMatch = REPO_PATTERN.exec(rawRepo);
  if (!repoMatch?.[1] || !repoMatch[2]) {
    problems.push("SIKEMUX_BUG_REPO is not in owner/repo format");
  }

  let privateKey: KeyObject | undefined;
  if (!inlineKey && !keyFile) {
    problems.push(
      "SIKEMUX_BUG_BOT_PRIVATE_KEY (or SIKEMUX_BUG_BOT_PRIVATE_KEY_FILE) is not set",
    );
  } else if (inlineKey) {
    try {
      privateKey = parseRsaPrivateKey(decodePemKey(inlineKey));
    } catch (error) {
      problems.push(`SIKEMUX_BUG_BOT_PRIVATE_KEY ${(error as Error).message}`);
    }
  } else if (keyFile) {
    let pem: string;
    try {
      pem = readFileSync(keyFile, "utf8");
    } catch (error) {
      problems.push(
        `SIKEMUX_BUG_BOT_PRIVATE_KEY_FILE ${keyFile} cannot be read (${(error as NodeJS.ErrnoException).code ?? "unknown error"})`,
      );
      pem = "";
    }
    if (pem) {
      try {
        privateKey = parseRsaPrivateKey(pem);
      } catch (error) {
        problems.push(
          `SIKEMUX_BUG_BOT_PRIVATE_KEY_FILE ${keyFile} ${(error as Error).message}`,
        );
      }
    }
  }

  if (
    !appId ||
    !installationId ||
    !privateKey ||
    !repoMatch?.[1] ||
    !repoMatch[2] ||
    problems.length > before
  ) {
    return null;
  }

  return {
    appId,
    installationId,
    privateKey,
    owner: repoMatch[1],
    repo: repoMatch[2],
  };
}

export function normalizeGithubHandle(
  handle: string | undefined,
): string | undefined {
  if (!handle) return undefined;
  const match = GITHUB_HANDLE.exec(handle.trim());
  return match?.[1];
}

function allowlistedOsLabel(os: string | undefined): string | null {
  if (!os) return null;
  const lower = os.trim().toLowerCase();
  if (
    lower.startsWith("macos") ||
    lower.startsWith("darwin") ||
    lower.startsWith("os x") ||
    lower.startsWith("osx")
  ) {
    return "os:macos";
  }
  if (
    lower.startsWith("linux") ||
    lower.includes("ubuntu") ||
    lower.includes("fedora")
  ) {
    return "os:linux";
  }
  if (lower.startsWith("win")) {
    return "os:windows";
  }
  if (
    lower.startsWith("ios") ||
    lower.startsWith("iphone") ||
    lower.startsWith("ipad")
  ) {
    return "os:ios";
  }
  if (lower.startsWith("android")) {
    return "os:android";
  }
  return null;
}

/**
 * Computes the strict server-side allowlist of GitHub labels for a bug report.
 * User strings are never copied verbatim into label names.
 */
export function allowlistedLabels(report: BugReportRequest): string[] {
  const labels = ["from-app"];
  const osLabel = allowlistedOsLabel(report.os);
  if (osLabel) labels.push(osLabel);
  if (report.channel && ALLOWLISTED_CHANNELS.has(report.channel)) {
    labels.push(`channel:${report.channel}`);
  }
  if (report.area && ALLOWLISTED_AREAS.has(report.area)) {
    labels.push(`area:${report.area}`);
  }
  return labels;
}

const SECRET_PATTERNS: readonly {
  pattern: RegExp;
  replace: string;
}[] = [
  {
    pattern:
      /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----/g,
    replace: "[REDACTED_PRIVATE_KEY]",
  },
  {
    pattern: /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b/g,
    replace: "[REDACTED_GITHUB_TOKEN]",
  },
  {
    pattern: /\bsk-ant-[A-Za-z0-9_-]{16,}\b/g,
    replace: "[REDACTED_ANTHROPIC_KEY]",
  },
  {
    pattern: /\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}\b/g,
    replace: "[REDACTED_OPENAI_KEY]",
  },
  {
    pattern: /\b(?:AKIA|ASIA|AIDA|AROA)[0-9A-Z]{16}\b/g,
    replace: "[REDACTED_AWS_KEY]",
  },
  {
    pattern:
      /(aws_secret_access_key\s*[:=]\s*["']?)[A-Za-z0-9/+=]{40}(["']?)/gi,
    replace: "$1[REDACTED_AWS_SECRET]$2",
  },
  {
    pattern: /\bxox[baprs]-[A-Za-z0-9-]{10,}\b/g,
    replace: "[REDACTED_SLACK_TOKEN]",
  },
  {
    pattern:
      /\b(?:(?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9]{16,}|re_[A-Za-z0-9_]{20,}|pdl_(?:live|sdbx)_apikey_[A-Za-z0-9_-]{16,}|whsec_[A-Za-z0-9+/=]{16,})\b/g,
    replace: "[REDACTED_API_KEY]",
  },
  {
    pattern:
      /\b(authorization\s*[:=]\s*(?:bearer|basic|token|sikemuxhost|sikemuxdevice)\s+)([A-Za-z0-9._~+/-]{12,}=*)/gi,
    replace: "$1[REDACTED]",
  },
  {
    pattern: /\b(Bearer\s+)([A-Za-z0-9._~+/-]{20,}=*)/gi,
    replace: "$1[REDACTED]",
  },
  {
    pattern:
      /\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b/g,
    replace: "[REDACTED_JWT]",
  },
  {
    pattern:
      /\b((?:postgres(?:ql)?|mysql|redis|rediss|mongodb(?:\+srv)?|amqps?|https?):\/\/[^/\s:@]+:)([^@\s]+)(@)/gi,
    replace: "$1[REDACTED]$3",
  },
  {
    pattern:
      /\b([A-Za-z0-9_.-]*(?:secret|token|password|passwd|api[_-]?key|private[_-]?key)[A-Za-z0-9_.-]*\s*[:=]\s*["']?)(?!\[REDACTED)([^\s"'`]{12,})(["']?)/gi,
    replace: "$1[REDACTED]$3",
  },
];

/** Defense-in-depth regex scrubber for common credentials, tokens, JWTs, and private keys. */
export function scrubSecrets(input: string): string {
  let out = input;
  for (const { pattern, replace } of SECRET_PATTERNS) {
    out = out.replace(pattern, replace);
  }
  return out;
}

function stripHtmlAndTrackingImages(prose: string): string {
  let out = prose;
  // Drop script/style elements and their contents first.
  out = out.replace(/<(script|style)\b[^>]*>[\s\S]*?<\/\1>/gi, "");
  // Drop HTML comments.
  out = out.replace(/<!--[\s\S]*?-->/g, "");
  // Drop raw HTML tags (including <img>, <a>, <iframe>, <svg>, <details>, etc.),
  // preserving exact canonical scrubber tokens for GFM-safe inline-code wrapping.
  out = out.replace(/<\/?[A-Za-z][A-Za-z0-9-]*(?:\s[^<>]*)?\/?>/g, (tag) =>
    CANONICAL_SCRUBBER_TOKENS.has(tag) ? tag : "",
  );
  // Drop unclosed HTML image/embed/script tag starts.
  out = out.replace(
    /<(?:img|svg|iframe|script|style|object|embed)\b[^\n]*/gi,
    "",
  );
  // Strip external tracking markdown images: ![alt](http...) / ![alt](//...) / ![alt](data:...)
  out = out.replace(
    /!\[[^\]]*\]\(\s*<?(?:https?:|\/\/|data:)[^)\n]*>?\s*\)/gi,
    "[image removed]",
  );
  // Strip reference-style markdown images (![alt][ref]) so hidden reference URLs cannot load pixels.
  out = out.replace(/!\[[^\]]*\]\[[^\]]*\]/g, "[image removed]");
  return out;
}

function escapeMentionsInProse(
  prose: string,
  allowedMention: string | undefined,
): string {
  const allowedLower = allowedMention?.toLowerCase();
  return prose.replace(
    /(^|[^\w/`\\])@([A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?(?:\/[A-Za-z0-9._-]+)?)\b/g,
    (match, prefix: string, handle: string) => {
      if (
        allowedLower &&
        !handle.includes("/") &&
        handle.toLowerCase() === allowedLower
      ) {
        return match;
      }
      return `${prefix}\`@${handle}\``;
    },
  );
}

function wrapScrubberTokensInProse(
  prose: string,
  adjacent: { precededByBacktick: boolean; followedByBacktick: boolean },
): string {
  // GFM parses bare <word> outside code spans as raw HTML and strips it; wrap canonical
  // tokens in inline code so they render visibly on GitHub Issues without merging backticks.
  return prose.replace(
    CANONICAL_SCRUBBER_TOKEN_RUN,
    (run, offset: number, source: string) => {
      const touchesBacktickBefore =
        offset > 0 ? source[offset - 1] === "`" : adjacent.precededByBacktick;
      const end = offset + run.length;
      const touchesBacktickAfter =
        end < source.length ? source[end] === "`" : adjacent.followedByBacktick;
      const left = touchesBacktickBefore ? " `" : "`";
      const right = touchesBacktickAfter ? "` " : "`";
      return `${left}${run}${right}`;
    },
  );
}

/**
 * Sanitizes markdown body text before posting to GitHub:
 * - Scrubs common secret patterns everywhere (including inside code blocks).
 * - Outside code blocks/spans: strips raw HTML, strips external tracking images,
 *   wraps bare `@mentions` in backticks unless matching `verifiedCreditHandle`,
 *   and wraps canonical scrubber tokens in inline code so GFM renders them visibly.
 */
export function sanitizeBugMarkdown(
  markdown: string,
  options: { verifiedCreditHandle?: string | undefined } = {},
): string {
  const scrubbed = scrubSecrets(markdown.replace(/\r\n?/g, "\n"));
  const allowed = normalizeGithubHandle(options.verifiedCreditHandle);
  // Split out fenced code blocks (``` or ~~~) and inline code spans so prose rules don't corrupt code.
  const segments = scrubbed.split(/(```[\s\S]*?```|~~~[\s\S]*?~~~|`[^`\n]+`)/g);
  return segments
    .map((segment, index) => {
      if (index % 2 === 1) return segment;
      const cleaned = stripHtmlAndTrackingImages(segment);
      const escaped = escapeMentionsInProse(cleaned, allowed);
      return wrapScrubberTokensInProse(escaped, {
        precededByBacktick: segments[index - 1]?.endsWith("`") ?? false,
        followedByBacktick: segments[index + 1]?.startsWith("`") ?? false,
      });
    })
    .join("")
    .trim();
}

export function sanitizeBugTitle(title: string): string {
  let out = scrubSecrets(title);
  out = out.replace(/<(script|style)\b[^>]*>[\s\S]*?<\/\1>/gi, "");
  out = out.replace(/<\/?[A-Za-z][A-Za-z0-9-]*(?:\s[^<>]*)?\/?>/g, (tag) =>
    CANONICAL_SCRUBBER_TOKENS.has(tag) ? tag : "",
  );
  out = out
    .replace(/[\r\n\t]+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();
  out = escapeMentionsInProse(out, undefined);
  return out.slice(0, 120).trim();
}

function safeFenceFor(content: string): string {
  let longest = 2;
  for (const match of content.matchAll(/`+/g)) {
    if (match[0].length > longest) longest = match[0].length;
  }
  return "`".repeat(longest + 1);
}

function cleanMetadataValue(value: string): string {
  return scrubSecrets(value)
    .replace(/[`\r\n|<>]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export interface FormattedGitHubIssue {
  title: string;
  body: string;
  labels: string[];
}

export function formatGitHubIssue(
  report: BugReportRequest,
  options: { verifiedCreditHandle?: string | undefined } = {},
): FormattedGitHubIssue {
  const verifiedHandle = normalizeGithubHandle(options.verifiedCreditHandle);
  const requestedHandle = normalizeGithubHandle(report.creditGithubHandle);

  const title = sanitizeBugTitle(report.title) || "Bug report";
  const bodyText = sanitizeBugMarkdown(report.body, {
    verifiedCreditHandle: verifiedHandle,
  });

  const envRows: string[] = [];
  if (report.appVersion) {
    envRows.push(
      `- **App version:** \`${cleanMetadataValue(report.appVersion)}\``,
    );
  }
  if (report.channel) {
    envRows.push(`- **Channel:** \`${report.channel}\``);
  }
  if (report.os || report.arch) {
    const osPart = [report.os, report.arch]
      .filter((part): part is string => Boolean(part))
      .map(cleanMetadataValue)
      .join(" / ");
    if (osPart) envRows.push(`- **Platform:** \`${osPart}\``);
  }
  if (report.area) {
    envRows.push(`- **Area:** \`${report.area}\``);
  }
  if (report.harness) {
    envRows.push(`- **Harness:** \`${cleanMetadataValue(report.harness)}\``);
  }
  if (report.sentryEventId) {
    envRows.push(
      `- **Sentry event:** \`${report.sentryEventId.toLowerCase()}\``,
    );
  }
  if (verifiedHandle) {
    envRows.push(`- **Reported by:** @${verifiedHandle}`);
  } else if (requestedHandle) {
    envRows.push(`- **Reported by:** \`@${requestedHandle}\``);
  }

  const sections: string[] = [bodyText || "_No description provided._"];

  if (envRows.length > 0) {
    sections.push(`### Environment\n\n${envRows.join("\n")}`);
  }

  if (report.diagnostics && report.diagnostics.trim().length > 0) {
    const cleanDiag = scrubSecrets(
      report.diagnostics.replace(/\r\n?/g, "\n"),
    ).trim();
    const fence = safeFenceFor(cleanDiag);
    sections.push(
      `<details>\n<summary>Diagnostics</summary>\n\n${fence}text\n${cleanDiag}\n${fence}\n\n</details>`,
    );
  }

  sections.push("---\n_Filed via Sikemux bug reporter._");

  return {
    title,
    body: sections.join("\n\n"),
    labels: allowlistedLabels(report),
  };
}

interface CachedToken {
  token: string;
  expiresAtMs: number;
}

export class GitHubBugBot implements BugBot {
  private readonly settings: BugBotSettings;
  private readonly fetcher: Fetch;
  private readonly apiBase: string;
  private readonly now: () => number;
  private readonly sleep: (ms: number) => Promise<void>;
  private readonly minSpacingMs: number;

  private cachedToken: CachedToken | null = null;
  private tokenInFlight: Promise<string> | null = null;
  private issueQueue: Promise<unknown> = Promise.resolve();
  private lastIssueSentAt = 0;

  constructor(
    settings: BugBotSettings,
    options: {
      fetcher?: Fetch;
      apiBase?: string;
      now?: () => number;
      sleep?: (ms: number) => Promise<void>;
      minSpacingMs?: number;
    } = {},
  ) {
    this.settings = settings;
    this.fetcher = options.fetcher ?? fetch;
    this.apiBase = (options.apiBase ?? DEFAULT_GITHUB_API_BASE).replace(
      /\/+$/,
      "",
    );
    this.now = options.now ?? Date.now;
    this.sleep =
      options.sleep ??
      ((ms) => new Promise((resolve) => setTimeout(resolve, ms)));
    this.minSpacingMs = options.minSpacingMs ?? DEFAULT_ISSUE_SPACING_MS;
  }

  /** Mints a short-lived RS256 GitHub App JWT using `jose`. */
  async mintAppJwt(): Promise<string> {
    const nowSec = Math.floor(this.now() / 1000);
    return new SignJWT({})
      .setProtectedHeader({ alg: "RS256" })
      .setIssuedAt(nowSec - 60)
      .setExpirationTime(nowSec + 9 * 60)
      .setIssuer(this.settings.appId)
      .sign(this.settings.privateKey);
  }

  private async installationToken(
    log: Logger,
    forceRefresh = false,
  ): Promise<string> {
    const current = this.cachedToken;
    if (
      !forceRefresh &&
      current &&
      this.now() < current.expiresAtMs - TOKEN_REFRESH_MARGIN_MS
    ) {
      return current.token;
    }
    if (this.tokenInFlight && !forceRefresh) {
      return this.tokenInFlight;
    }

    const request = (async () => {
      const jwt = await this.mintAppJwt();
      const url = `${this.apiBase}/app/installations/${this.settings.installationId}/access_tokens`;
      let response: Response;
      try {
        response = await this.fetcher(url, {
          method: "POST",
          headers: {
            accept: "application/vnd.github+json",
            authorization: `Bearer ${jwt}`,
            "content-type": "application/json",
            "user-agent": GITHUB_USER_AGENT,
            "x-github-api-version": GITHUB_API_VERSION,
          },
          body: JSON.stringify({
            repositories: [this.settings.repo],
            permissions: { issues: "write" },
          }),
          signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
        });
      } catch (error) {
        log.warn(
          { err: error },
          "failed to reach GitHub for installation token",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          "Could not reach GitHub to file this bug report. Try again shortly.",
        );
      }

      if (!response.ok) {
        const detail = await response.text().catch(() => "");
        log.warn(
          { status: response.status, detail: detail.slice(0, 200) },
          "GitHub rejected installation token request",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          "GitHub bug reporter authentication failed. Try again shortly.",
        );
      }

      const data = (await response.json().catch(() => null)) as {
        token?: unknown;
        expires_at?: unknown;
      } | null;
      if (typeof data?.token !== "string" || data.token.length === 0) {
        log.warn("GitHub installation token response missing token");
        throw new ApiFailure(
          503,
          "unavailable",
          "GitHub returned an unexpected authentication response.",
        );
      }

      const parsedExpiry =
        typeof data.expires_at === "string"
          ? Date.parse(data.expires_at)
          : Number.NaN;
      const expiresAtMs = Number.isFinite(parsedExpiry)
        ? parsedExpiry
        : this.now() + 55 * 60_000;
      this.cachedToken = { token: data.token, expiresAtMs };
      return data.token;
    })();

    this.tokenInFlight = request;
    try {
      return await request;
    } finally {
      if (this.tokenInFlight === request) {
        this.tokenInFlight = null;
      }
    }
  }

  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    const run = this.issueQueue.then(task);
    this.issueQueue = run.catch(() => undefined);
    return run;
  }

  private async waitForIssueSpacing(): Promise<void> {
    if (this.lastIssueSentAt > 0 && this.minSpacingMs > 0) {
      const elapsed = this.now() - this.lastIssueSentAt;
      if (elapsed < this.minSpacingMs) {
        await this.sleep(this.minSpacingMs - elapsed);
      }
    }
    this.lastIssueSentAt = this.now();
  }

  private async postIssue(
    issue: FormattedGitHubIssue,
    token: string,
    log: Logger,
  ): Promise<Response> {
    await this.waitForIssueSpacing();
    const url = `${this.apiBase}/repos/${this.settings.owner}/${this.settings.repo}/issues`;
    try {
      return await this.fetcher(url, {
        method: "POST",
        headers: {
          accept: "application/vnd.github+json",
          authorization: `Bearer ${token}`,
          "content-type": "application/json",
          "user-agent": GITHUB_USER_AGENT,
          "x-github-api-version": GITHUB_API_VERSION,
        },
        body: JSON.stringify({
          title: issue.title,
          body: issue.body,
          labels: issue.labels,
        }),
        signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
      });
    } catch (error) {
      log.warn({ err: error }, "failed to reach GitHub issues endpoint");
      throw new ApiFailure(
        503,
        "unavailable",
        "Could not reach GitHub to file this bug report. Try again shortly.",
      );
    }
  }

  async fileIssue(
    report: BugReportRequest,
    options: { verifiedCreditHandle?: string | undefined; log: Logger },
  ): Promise<FiledIssue> {
    const formatted = formatGitHubIssue(report, {
      verifiedCreditHandle: options.verifiedCreditHandle,
    });

    return this.enqueue(async () => {
      let token = await this.installationToken(options.log);
      let response = await this.postIssue(formatted, token, options.log);

      if (response.status === 401) {
        await response.body?.cancel();
        this.cachedToken = null;
        token = await this.installationToken(options.log, true);
        response = await this.postIssue(formatted, token, options.log);
      }

      if (!response.ok) {
        const detail = await response.text().catch(() => "");
        options.log.warn(
          { status: response.status, detail: detail.slice(0, 200) },
          "GitHub rejected bug report issue creation",
        );
        throw new ApiFailure(
          503,
          "unavailable",
          "GitHub could not accept this bug report right now. Try again shortly.",
        );
      }

      const data = (await response.json().catch(() => null)) as {
        number?: unknown;
        html_url?: unknown;
      } | null;
      if (
        typeof data?.number !== "number" ||
        !Number.isInteger(data.number) ||
        data.number < 1 ||
        typeof data?.html_url !== "string" ||
        data.html_url.length === 0
      ) {
        options.log.warn("GitHub issue response missing number or html_url");
        throw new ApiFailure(
          503,
          "unavailable",
          "GitHub returned an unexpected response while filing the bug report.",
        );
      }

      return {
        issueNumber: data.number,
        issueUrl: data.html_url,
      };
    });
  }
}
