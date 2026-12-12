#!/usr/bin/env node
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const SKIP_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  "docs-site",
  "build",
  "dist",
  "marketing",
]);
const topDirs = new Set(
  readdirSync(root).filter(
    (name) => !SKIP_DIRS.has(name) && statSync(join(root, name)).isDirectory(),
  ),
);

function collectDocs(dir, predicate, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) collectDocs(full, predicate, out);
    } else if (predicate(relative(root, full))) {
      out.push(full);
    }
  }
  return out;
}

const docs = [
  ...["README.md", "CONTRIBUTING.md", "DESIGN.md", "AGENTS.md"].map((f) =>
    join(root, f),
  ),
  ...collectDocs(root, (rel) => rel.endsWith("/AGENTS.md")),
  ...collectDocs(
    join(root, "docs"),
    (rel) =>
      rel.endsWith(".md") && !rel.startsWith("docs/architecture/superseded/"),
  ),
].filter((file) => existsSync(file));

const errors = [];
const IGNORED = /(^|\/)(target|build|dist|node_modules)(\/|$)/;

function isRepoPathCandidate(token) {
  if (
    !token.includes("/") ||
    /[\s<>*{}?=$'"()[\]|;:@~]|^\.{0,2}\/|^-|::|\.\.\.|…/.test(token)
  ) {
    return false;
  }
  const head = token.split("/")[0];
  return topDirs.has(head) || /^sikemux-[a-z0-9-]+$/.test(head);
}

for (const file of docs) {
  const relFile = relative(root, file);
  let inFence = false;
  for (const [index, line] of readFileSync(file, "utf8")
    .split("\n")
    .entries()) {
    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    for (const [, raw] of line.matchAll(/`([^`]+)`/g)) {
      const candidate = raw.replace(/\/$/, "");
      if (!isRepoPathCandidate(candidate) || IGNORED.test(candidate)) continue;
      if (!existsSync(join(root, candidate))) {
        errors.push(`${relFile}:${index + 1}: missing path \`${raw}\``);
      }
    }
    for (const match of line.matchAll(/\]\((?:<([^>]+)>|([^)\s]+))\)/g)) {
      const href = match[1] ?? match[2];
      if (/^(https?:|mailto:|#)/.test(href)) continue;
      const target = href.split("#")[0];
      if (!target || existsSync(resolve(dirname(file), target))) continue;
      errors.push(`${relFile}:${index + 1}: broken link (${href})`);
    }
  }
}

if (errors.length > 0) {
  console.error(errors.join("\n"));
  process.exit(1);
}
console.log(`check-doc-paths: ${docs.length} docs ok`);
