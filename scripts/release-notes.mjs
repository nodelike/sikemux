#!/usr/bin/env node
// Lists what the commits after <from>, up to <to>, changed for people, one bullet a change,
// oldest first: a commit's `Docs:` lines, or its subject when it has none. Prints nothing
// when nobody would notice any of them. What only people on nightly can see yet, in a commit's
// `Nightly:` lines or about Team, is listed with --nightly alone.
import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const CODE = {
  app: /^(app\/(src|crates|assets|locales)|crates|plugins|helpers|shared|packaging|tools)\/|^Cargo\.toml$/,
  phone: /^(mobile\/(app|ios|native)|crates\/sikemux-(mobile|wire|client))\//,
};
const PHONES = /^(mobile|crates\/sikemux-mobile)\//;
const PHONE_WORDS = /\b(phones?|android|iphone|ios)\b/i;
const MAC = /^app\/src\//;
const UNSEEN_FILES =
  /(^|[/_])tests?(\/|\.\w+$)|[/._-]test\.\w+$|^app\/src\/drive\.rs$|\/Cargo\.toml$|\.(md|lock)$|^mobile\/(app\/scripts|ios\/\w*Tests)\//;
const UNSEEN_KINDS =
  /^(test|chore|docs|ci|build|refactor|style|film|shots|drive|deps|release|server|deploy)$| (test|check)s?$/;
const UNSEEN_WORDS =
  /\b(tests?|unused|(byte|schema) budgets?|swift-format|clippy|rustfmt|cargo\s+fmt|eslint|prettier)\b/i;
// Internal PR review, audit, rebase, and migration-housekeeping follow-ups without a `Docs:` line.
const INTERNAL_SUBJECT =
  /\b(?:(?:re-?)?audit|review)\s+(?:findings?|feedback|comments?|fixes?|nits?)\b|\b(?:address|resolve|fix|handle|apply)\s+pr\s*#\d+\b|\b(?:after|per|against|from)\s+(?:a\s+)?(?:(?:security|delta|code|adversarial)\s+)*(?:audit|review|rebase)\b|\brebase\b.*\bonto\s+main\b|\brenumber\b.*\bmigration\b|\bdelta\s+security\s+gaps?\b/i;
const READABLE = 160;
/** About Team, which stable doesn't have, in whichever line of a commit says it. */
const TEAM = /\borgs?\b|\bTeam (plan|preview)\b|^team: /i;
const LEADING_BRANDS = [
  [/^ui\b/i, "UI"],
  [/^macos\b/i, "macOS"],
  [/^ios\b/i, "iOS"],
  [/^a2a\b/i, "A2A"],
  [/^mcp\b/i, "MCP"],
  [/^ssh\b/i, "SSH"],
  [/^lsp\b/i, "LSP"],
  [/^pty\b/i, "PTY"],
  [/^cli\b/i, "CLI"],
  [/^api\b/i, "API"],
  [/^sso\b/i, "SSO"],
  [/^oauth\b/i, "OAuth"],
  [/^gpui\b/i, "GPUI"],
];

function commits(from, to) {
  const log = execFileSync(
    "git",
    [
      "log",
      "--reverse",
      "--no-merges",
      "--no-renames",
      "--name-only",
      "--format=%x01%H%x00%s%x00%b%x00",
      `${from}..${to}`,
    ],
    { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  );
  return log
    .split("\x01")
    .slice(1)
    .map((entry) => {
      const [sha, subject, body, files] = entry.split("\0");
      return { sha, subject, body, files: files.split("\n").filter(Boolean) };
    });
}

/** What each line of the body marked `label:` says, its wrapped lines joined. */
function marked(label, body) {
  const said = [];
  let open = false;
  for (const line of body.split("\n")) {
    if (line.startsWith(`${label}: `)) {
      said.push(line.slice(label.length + 2).trim());
      open = true;
    } else if (!line.trim() || /^[A-Z][A-Za-z-]*: /.test(line)) open = false;
    else if (open) said[said.length - 1] += ` ${line.trim()}`;
  }
  return said;
}

/** `fix(rail)!: the chip waits` as its kind `fix`, area `rail` and words. */
function parts(subject) {
  const [, kind, area, words] =
    /^([^:()`"]{1,30})(?:\(([^)]*)\))?!?: (.*)$/.exec(subject) ?? [];
  return words ? { kind, area: area ?? kind, words } : { words: subject };
}

/** Its first sentence, and no more of a long one than reads in a line. */
export function readable(text) {
  let line = /^.*?[^.]\.(?=\s|$)/.exec(text)?.[0] ?? text;
  if (line.length > READABLE) {
    const clause = line.lastIndexOf("; ", READABLE);
    const pause = line.lastIndexOf(", ", READABLE);
    if (clause > 0) line = line.slice(0, clause);
    else if (pause > 0) line = `${line.slice(0, pause)}…`;
  }
  // GitHub would read a bare tag as HTML, and an @name as a person to notify.
  let out = line
    .replace(/\.$/, "")
    .replace(/`[^`]*`|<[^<>]+>|(?<!\w)@\w+/g, (it) =>
      it.startsWith("`") ? it : `\`${it}\``,
    );
  for (const [pattern, replacement] of LEADING_BRANDS) {
    if (pattern.test(out)) return out.replace(pattern, replacement);
  }
  return out.replace(/^(?!iOS\b|macOS\b)[a-z](?![\w.-]*_)/, (first) =>
    first.toUpperCase(),
  );
}

function notesForCommit({ subject, body, files }, audience, nightly) {
  const docs = marked("Docs", body);
  const early = marked("Nightly", body);
  const said = [...docs, ...(nightly ? early : [])].filter(
    (line) => !/^none\b/i.test(line),
  );
  const code = files.some(
    (file) => CODE[audience].test(file) && !UNSEEN_FILES.test(file),
  );
  if (said.length) {
    if (audience === "phone") {
      const mac = files.some((file) => MAC.test(file));
      const here = said.filter((line) => !mac || PHONE_WORDS.test(line));
      return code ? here.map(readable) : [];
    }
    return files.every((file) => PHONES.test(file)) ? [] : said.map(readable);
  }
  if (!code || early.length || docs.some((line) => /^none\.?$/i.test(line)))
    return [];
  const { kind, area, words } = parts(subject);
  if ([kind, area].some((it) => it && UNSEEN_KINDS.test(it))) return [];
  if (UNSEEN_WORDS.test(words) || INTERNAL_SUBJECT.test(subject)) return [];
  return [readable(area ? `${area}: ${words}` : words)];
}

export function extractNotes(all, { audience = "app", nightly = false } = {}) {
  const undone = new Set();
  for (const revert of all.filter(({ subject }) =>
    /^revert\b/i.test(subject),
  )) {
    const named = /\b[0-9a-f]{7,40}\b/.exec(revert.body)?.[0];
    const reverted = named && all.find(({ sha }) => sha.startsWith(named));
    if (reverted) undone.add(reverted).add(revert);
  }
  const listed = all
    .filter((commit) => !undone.has(commit))
    .flatMap((commit) => notesForCommit(commit, audience, nightly))
    .filter((line) => nightly || !TEAM.test(line));
  return [...new Set(listed)];
}

function canonicalPath(path) {
  try {
    return realpathSync(path);
  } catch {
    return resolve(path);
  }
}

const isCli =
  Boolean(process.argv[1]) &&
  canonicalPath(process.argv[1]) ===
    canonicalPath(fileURLToPath(import.meta.url));

if (isCli) {
  const args = process.argv.slice(2);
  const nightly = args.includes("--nightly");
  const [audience, from, to] = args.filter((arg) => arg !== "--nightly");
  if (!CODE[audience] || !to) {
    console.error("Usage: release-notes.mjs app|phone <from> <to> [--nightly]");
    process.exit(2);
  }
  for (const line of extractNotes(commits(from, to), { audience, nightly })) {
    console.log(`- ${line}`);
  }
}
