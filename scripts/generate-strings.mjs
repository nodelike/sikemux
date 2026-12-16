#!/usr/bin/env node
// Keeps the desktop app's locale catalogs, app/locales/*.json, in step with the
// `t!("…")` and `n!("…")` calls in app/src and the commands' words in keybindings.json: unused
// keys and empty values are pruned, and keys stay sorted. Untranslated strings fall back to
// English at runtime without adding empty stubs; run with `--list` to print missing keys.
import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const root = new URL("..", import.meta.url).pathname;
const localesDir = join(root, "app/locales");

function* rustFiles(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) yield* rustFiles(path);
    else if (name.endsWith(".rs")) yield path;
  }
}

const call = /\b[tn]!\(\s*"((?:[^"\\]|\\.)*)"/g;
const used = new Set();
const searchEntry =
  /\b(?:section|row)\(\s*\w+,\s*"((?:[^"\\]|\\.)*)",\s*(?:"((?:[^"\\]|\\.)*)",\s*)?"/g;
for (const file of rustFiles(join(root, "app/src"))) {
  const source = readFileSync(file, "utf8");
  for (const [, literal] of source.matchAll(call)) {
    used.add(JSON.parse(`"${literal}"`));
  }
  if (file.includes("/settings/")) {
    for (const [, first, second] of source.matchAll(searchEntry)) {
      for (const literal of [first, second])
        if (literal) used.add(JSON.parse(`"${literal}"`));
    }
  }
}

const shortcuts = JSON.parse(
  readFileSync(
    join(root, "crates/sikemux-core/src/assets/keybindings.json"),
    "utf8",
  ),
);
for (const shortcut of shortcuts) {
  for (const said of [shortcut.label, shortcut.detail, shortcut.category])
    if (said) used.add(said);
}

const checkOnly = process.argv.includes("--check");
const listMissing = process.argv.includes("--list");
const localeFiles = readdirSync(localesDir)
  .filter((name) => name.endsWith(".json"))
  .sort();
if (localeFiles.length === 0) {
  console.error("No locale JSON files found in app/locales");
  process.exit(1);
}

const sortedUsed = [...used].sort();
const catalogs = new Map();
const outOfDate = [];

for (const file of localeFiles) {
  const filePath = join(localesDir, file);
  const current = readFileSync(filePath, "utf8");
  const parsed = JSON.parse(current);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    console.error(`Locale file is not a JSON object: app/locales/${file}`);
    process.exit(1);
  }
  const nextEntries = {};
  for (const key of sortedUsed) {
    if (!Object.hasOwn(parsed, key)) continue;
    const value = parsed[key];
    if (typeof value === "string" && value.length > 0) {
      nextEntries[key] = value;
    }
  }
  catalogs.set(file, nextEntries);
  const next = `${JSON.stringify(nextEntries, null, 2)}\n`;
  if (next !== current) {
    if (checkOnly) {
      outOfDate.push(`app/locales/${file}`);
    } else if (!listMissing) {
      writeFileSync(filePath, next);
    }
  }
}

if (checkOnly && outOfDate.length > 0) {
  console.error(
    `Locale files are out of date (${outOfDate.join(", ")}); run pnpm strings:generate`,
  );
  process.exit(1);
}

const untranslated = [];
for (const key of sortedUsed) {
  if (localeFiles.some((file) => !Object.hasOwn(catalogs.get(file), key))) {
    untranslated.push(key);
  }
}

if (listMissing) {
  for (const key of untranslated) console.log(key);
}
console.log(
  `✓ strings: ${used.size} strings, ${untranslated.length} untranslated`,
);
