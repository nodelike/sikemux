#!/usr/bin/env node
// Fails when the Rust no longer gives a wire symbol that the iPhone app, the
// Android app, or the notch island still names. Comparing generated Swift and
// Kotlin against main takes a second where full phone builds take minutes.

import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const GENERATED_SWIFT = [
  "helpers/notch/Sources/NotchKit/Wire.generated.swift",
  "mobile/ios/Sikemux/Core/Wire.generated.swift",
  "mobile/ios/Shared/Notify/Card.generated.swift",
  "mobile/ios/Shared/Glance/Glance.generated.swift",
];
const GENERATED_KOTLIN =
  "mobile/android/app/build/generated/wire/com/nodelike/sikemux/core/Wire.generated.kt";
const GENERATOR_INPUTS = [
  "crates",
  "scripts/generate-wire-types.mjs",
  "scripts/wire",
  "helpers/notch/wire.json",
];
const ARCHIVE_INPUTS = [
  "crates",
  "scripts/generate-wire-types.mjs",
  "helpers/notch/wire.json",
];

const git = (...args) =>
  execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();

function tryGit(...args) {
  try {
    return execFileSync("git", args, {
      cwd: root,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
}

function resolveBase() {
  const at = process.argv.indexOf("--base");
  if (at !== -1) {
    const ref = process.argv[at + 1];
    if (!ref) return null;
    if (tryGit("rev-parse", "--verify", `${ref}^{commit}`)) return ref;
    tryGit("fetch", "-q", "--depth=1", "origin", ref);
    return tryGit("rev-parse", "--verify", `${ref}^{commit}`) ? ref : null;
  }
  return (
    tryGit("merge-base", "HEAD", "refs/heads/main") ??
    tryGit("merge-base", "HEAD", "refs/remotes/origin/main") ??
    tryGit("rev-parse", "--verify", "HEAD~1")
  );
}

const base = resolveBase();
execFileSync("node", [join(root, "scripts/generate-wire-types.mjs")], {
  stdio: "inherit",
});
if (!base) process.exit(0);
const hasUncommitted =
  git("status", "--porcelain", "--", ...GENERATOR_INPUTS).length > 0;
if (base === git("rev-parse", "HEAD") && !hasUncommitted) process.exit(0);

function declaredSwift(checkout) {
  const names = new Set();
  for (const file of GENERATED_SWIFT) {
    const path = join(checkout, file);
    if (!existsSync(path)) continue;
    const text = readFileSync(path, "utf8");
    for (const [, name] of text.matchAll(
      /^\s*(?:public\s+|indirect\s+)*(?:struct|enum|class|typealias|protocol)\s+(\w+)/gm,
    ))
      names.add(name);
  }
  return names;
}

function declaredKotlin(checkout) {
  const path = join(checkout, GENERATED_KOTLIN);
  if (!existsSync(path)) return new Set();
  const text = readFileSync(path, "utf8");
  const names = new Set();
  let container = null;
  let kind = null;

  for (const line of text.split("\n")) {
    if (line === "}") {
      container = null;
      kind = null;
      continue;
    }
    const top = line.match(
      /^(?:(?:public|internal|sealed|enum|data|value)\s+)*(?:class|interface|object|typealias)\s+(\w+)/,
    );
    if (top) {
      names.add(top[1]);
      if (line.includes("{")) {
        container = top[1];
        if (line.startsWith("sealed ")) kind = "sealed";
        else if (line.startsWith("enum ")) kind = "enum";
        else if (top[1] === "PhoneCall") kind = "calls";
        else kind = null;
      }
      continue;
    }
    if (!container || !kind) continue;
    if (kind === "calls") {
      const call = line.match(/^ {4}object\s+(\w+)\s*:/);
      if (call) names.add(`${container}.${call[1]}`);
    } else if (kind === "sealed") {
      const variant = line.match(/^ {4}(?:data\s+)?(?:class|object)\s+(\w+)\b/);
      if (variant) names.add(`${container}.${variant[1]}`);
    } else if (kind === "enum") {
      const entry = line.match(/^ {4}([A-Z][A-Z0-9_]*)\s*\(/);
      if (entry) names.add(`${container}.${entry[1]}`);
    }
  }
  return names;
}

function findUses(gone, pathspecs) {
  return gone.flatMap((name) => {
    try {
      return git("grep", "--untracked", "-F", "-nw", name, "--", ...pathspecs)
        .split("\n")
        .filter(Boolean)
        .map((line) => `${line.slice(0, 160)}   (${name})`);
    } catch {
      return [];
    }
  });
}

const before = mkdtempSync(join(tmpdir(), "wire-uses-base-"));
let goneSwift;
let goneKotlin;
try {
  const optionalInputs = git(
    "ls-tree",
    "--name-only",
    base,
    "scripts/wire",
    "mobile/wire.json",
    "mobile/app/wire.json",
  )
    .split("\n")
    .filter(Boolean);
  const archive = execFileSync(
    "git",
    ["archive", base, "--", ...ARCHIVE_INPUTS, ...optionalInputs],
    {
      cwd: root,
      maxBuffer: 1 << 30,
    },
  );
  execFileSync("tar", ["-x", "-C", before], { input: archive });
  execFileSync("node", [join(before, "scripts/generate-wire-types.mjs")], {
    stdio: "ignore",
  });
  const nowSwift = declaredSwift(root);
  goneSwift = [...declaredSwift(before)].filter((name) => !nowSwift.has(name));
  const nowKotlin = declaredKotlin(root);
  goneKotlin = [...declaredKotlin(before)].filter(
    (name) => !nowKotlin.has(name),
  );
} finally {
  rmSync(before, { recursive: true, force: true });
}

const swiftUses = findUses(goneSwift, [
  "mobile/ios/*.swift",
  "helpers/notch/*.swift",
  ":!*.generated.swift",
]);
const kotlinUses = findUses(goneKotlin, ["mobile/android/app/src/*.kt"]);

let failed = false;
if (swiftUses.length > 0) {
  console.error(
    `The Swift these name a wire type the Rust no longer has; change it with the Rust:\n${swiftUses.join("\n")}`,
  );
  failed = true;
}
if (kotlinUses.length > 0) {
  console.error(
    `The Kotlin these name a wire symbol the Rust no longer has; change it with the Rust:\n${kotlinUses.join("\n")}`,
  );
  failed = true;
}
if (failed) process.exit(1);
