#!/usr/bin/env node
// Fails when a tracked Markdown file lives outside the allowed docs, README,
// AGENTS/CLAUDE, skill, film, eval, or fixture locations.

import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");

const EXACT = new Set([
  "AGENTS.md",
  "CLAUDE.md",
  "CONTRIBUTING.md",
  "DESIGN.md",
  "README.md",
  "RELEASE_CHANGES.md",
  "RELEASE_NOTES.md",
  "SECURITY.md",
  "mobile/RELEASE_NOTES.md",
  "tools/SIKEMUX_GUIDE.md",
]);

const PATTERNS = [
  /^README\.[A-Za-z0-9-]+\.md$/,
  /(?:^|\/)(?:AGENTS|CLAUDE|README|SKILL)\.md$/,
  /^docs\//,
  /^docs-site\//,
  /^film\//,
  /^\.github\//,
  /^evals\//,
  /^crates\/sikemux-markdown\/tests\//,
];

function allowed(file) {
  return EXACT.has(file) || PATTERNS.some((pattern) => pattern.test(file));
}

const files = execFileSync("git", ["ls-files", "*.md"], {
  cwd: root,
  encoding: "utf8",
})
  .split("\n")
  .filter(Boolean);

const disallowed = files.filter((file) => !allowed(file));
if (disallowed.length > 0) {
  console.error(
    `Tracked Markdown files outside allowed locations:\n${disallowed.map((f) => `  ${f}`).join("\n")}`,
  );
  console.error(
    "Put temporary notes outside the repo instead of committing ad-hoc .md files.",
  );
  process.exit(1);
}
