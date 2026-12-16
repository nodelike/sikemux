#!/usr/bin/env node
// Mirrors Android's CheckArchitectureTask for mobile/ios/Sikemux:
// bans utils/helpers/common folders, caps new Swift files at 400 lines (ratcheted via
// scripts/ios-arch.json), keeps UI/ free of feature/app layer references, and prevents
// non-App/ files from depending upward on App entrypoints.

import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";

const root = resolve(import.meta.dirname, "..");
const IOS_ROOT = join(root, "mobile/ios/Sikemux");
const BASELINE = join(root, "scripts/ios-arch.json");
const MAX_LINES = 400;
const FORBIDDEN_DIRS = new Set(["utils", "helpers", "common"]);
const FEATURE_AND_APP_LAYERS = new Set([
  "App",
  "Account",
  "Artifacts",
  "Browser",
  "Calls",
  "Chat",
  "Devices",
  "Glance",
  "Lock",
  "Notify",
  "Stash",
]);
const APP_ENTRYPOINTS = ["SikemuxApp", "RootView"];

function walk(dir, files = [], dirs = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      dirs.push(full);
      walk(full, files, dirs);
    } else if (
      entry.name.endsWith(".swift") &&
      !entry.name.endsWith(".generated.swift")
    ) {
      files.push(full);
    }
  }
  return { files, dirs };
}

function stripCommentsAndStrings(src) {
  return src
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/\/\/[^\n]*/g, "")
    .replace(/"(?:\\.|[^"\\])*"/g, '""');
}

function collectTopLevelTypes(files) {
  const byLayer = new Map();
  const declRe =
    /^(?:(?:public|internal|final|indirect|@MainActor|@Observable)\s+)*(?:struct|class|enum|actor|protocol)\s+([A-Z][A-Za-z0-9_]*)\b/gm;

  for (const file of files) {
    const relFromIos = relative(IOS_ROOT, file);
    const layer = relFromIos.split(sep)[0];
    if (!FEATURE_AND_APP_LAYERS.has(layer)) continue;
    const content = readFileSync(file, "utf8");
    const types = byLayer.get(layer) ?? new Set();
    for (const match of content.matchAll(declRe)) {
      types.add(match[1]);
    }
    byLayer.set(layer, types);
  }
  return byLayer;
}

const { files, dirs } = walk(IOS_ROOT);
const oversized = {};
for (const file of files) {
  const rel = relative(root, file);
  const lineCount = readFileSync(file, "utf8").split("\n").length;
  if (lineCount > MAX_LINES) oversized[rel] = lineCount;
}
const sortedOversized = Object.fromEntries(
  Object.entries(oversized).sort(([a], [b]) => a.localeCompare(b)),
);

if (process.argv.includes("--write")) {
  writeFileSync(
    BASELINE,
    `${JSON.stringify({ maxLines: sortedOversized }, null, 2)}\n`,
  );
  process.exit(0);
}

const violations = [];

for (const dir of dirs) {
  const relFromIos = relative(IOS_ROOT, dir);
  for (const segment of relFromIos.split(sep)) {
    if (FORBIDDEN_DIRS.has(segment.toLowerCase())) {
      violations.push(
        `${relative(root, dir)} uses forbidden directory name '${segment}'`,
      );
    }
  }
}

const baseline = JSON.parse(readFileSync(BASELINE, "utf8")).maxLines ?? {};
for (const [rel, lines] of Object.entries(sortedOversized)) {
  const limit = baseline[rel] ?? MAX_LINES;
  if (lines > limit) {
    violations.push(
      `${rel} has ${lines} lines (limit ${limit}; new files cap at ${MAX_LINES})`,
    );
  }
}

const layerTypes = collectTopLevelTypes(files);
const forbiddenInUi = [];
for (const [layer, types] of layerTypes) {
  for (const typeName of types) {
    forbiddenInUi.push({
      layer,
      typeName,
      re: new RegExp(`(?<![.\\w])${typeName}\\b`),
    });
  }
}
const appEntryRes = APP_ENTRYPOINTS.map((name) => ({
  name,
  re: new RegExp(`(?<![.\\w])${name}\\b`),
}));

for (const file of files) {
  const rel = relative(root, file);
  const layer = relative(IOS_ROOT, file).split(sep)[0];
  const cleaned = stripCommentsAndStrings(readFileSync(file, "utf8"));

  if (layer === "UI") {
    for (const { layer: targetLayer, typeName, re } of forbiddenInUi) {
      if (re.test(cleaned)) {
        violations.push(
          `${rel} (UI/) must not reference ${targetLayer}/ type '${typeName}'`,
        );
      }
    }
  }

  if (layer !== "App") {
    for (const { name, re } of appEntryRes) {
      if (re.test(cleaned)) {
        violations.push(
          `${rel} (${layer}/) must not depend upward on App/ entrypoint '${name}'`,
        );
      }
    }
  }
}

if (violations.length) {
  console.error("iOS architecture check failed:");
  for (const v of violations) console.error(` - ${v}`);
  process.exit(1);
}
