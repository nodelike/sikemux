#!/usr/bin/env node
// Fails when a file in app/src (outside app/src/theme.rs) hardcodes rgb/rgba/hsla colors
// more often than scripts/app-colors.json allows. Colors belong in theme tokens (DESIGN.md).

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const BASELINE = join(root, "scripts/app-colors.json");
const COLOR_LITERAL = /\b(?:rgb|rgba|hsla)\(/g;
const EXEMPT = new Set(["app/src/theme.rs"]);

function* rustFiles(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* rustFiles(path);
    else if (entry.name.endsWith(".rs")) yield path;
  }
}

const counts = {};
for (const path of rustFiles(join(root, "app/src"))) {
  const rel = relative(root, path);
  if (EXEMPT.has(rel)) continue;
  const found = readFileSync(path, "utf8").match(COLOR_LITERAL)?.length ?? 0;
  if (found) counts[rel] = found;
}
const sorted = Object.fromEntries(
  Object.entries(counts).sort(([a], [b]) => a.localeCompare(b)),
);

if (process.argv.includes("--write")) {
  writeFileSync(BASELINE, `${JSON.stringify(sorted, null, 2)}\n`);
  process.exit(0);
}

const allowed = JSON.parse(readFileSync(BASELINE, "utf8"));
const over = Object.entries(sorted).filter(
  ([path, found]) => found > (allowed[path] ?? 0),
);
for (const [path, found] of over) {
  console.error(
    `${path} hardcodes ${found} rgb/rgba/hsla color calls, ${allowed[path] ?? 0} allowed`,
  );
}
if (over.length) {
  console.error(
    "Use theme tokens from app/src/theme.rs instead (DESIGN.md). When a raw color is genuinely required, run node scripts/check-app-colors.mjs --write and explain why in the commit.",
  );
  process.exit(1);
}
