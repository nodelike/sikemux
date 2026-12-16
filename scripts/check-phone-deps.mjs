#!/usr/bin/env node
// Fails when the phone's Rust (sikemux-mobile) builds with sikemux-core, sikemux-pty or
// workspace-hack, on any platform, or when a crate under app/crates/ depends on sikemux-*.

import { execFileSync } from "node:child_process";
import { relative, resolve, sep } from "node:path";

const root = resolve(import.meta.dirname, "..");
const PHONE = "sikemux-mobile";
const BANNED = ["sikemux-core", "sikemux-pty", "workspace-hack"];

const metadata = JSON.parse(
  execFileSync("cargo", ["metadata", "--format-version", "1", "--locked"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 1 << 28,
  }),
);
const names = new Map(metadata.packages.map((pkg) => [pkg.id, pkg.name]));
const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
const linked = (dep) => dep.dep_kinds.some((kind) => kind.kind !== "dev");

let failed = false;

const phone = metadata.packages.find((pkg) => pkg.name === PHONE);
if (!phone) throw new Error(`${PHONE} is not in the workspace`);

const via = new Map([[phone.id, null]]);
const queue = [phone.id];
while (queue.length) {
  const id = queue.shift();
  for (const dep of nodes.get(id)?.deps ?? []) {
    if (!linked(dep) || via.has(dep.pkg)) continue;
    via.set(dep.pkg, id);
    queue.push(dep.pkg);
  }
}

const found = [...via.keys()].filter((id) => BANNED.includes(names.get(id)));
for (const id of found) {
  const path = [];
  for (let at = id; at; at = via.get(at)) path.unshift(names.get(at));
  console.error(
    `${PHONE} must not depend on ${names.get(id)}: ${path.join(" → ")}`,
  );
}
if (found.length) {
  console.error(
    "The phone links only sikemux-wire and sikemux-client; see AGENTS.md, Protocol and clients.",
  );
  failed = true;
}

const appCratesPrefix = `app${sep}crates${sep}`;
const workspaceIds = new Set(metadata.workspace_members);
const appCrates = metadata.packages.filter(
  (pkg) =>
    workspaceIds.has(pkg.id) &&
    relative(root, pkg.manifest_path).startsWith(appCratesPrefix),
);

for (const crate of appCrates) {
  const seen = new Map([[crate.id, null]]);
  const walk = [crate.id];
  while (walk.length) {
    const id = walk.shift();
    for (const dep of nodes.get(id)?.deps ?? []) {
      if (seen.has(dep.pkg)) continue;
      seen.set(dep.pkg, id);
      walk.push(dep.pkg);
    }
  }
  const bad = [...seen.keys()].filter(
    (id) => id !== crate.id && names.get(id)?.startsWith("sikemux-"),
  );
  for (const id of bad) {
    const path = [];
    for (let at = id; at; at = seen.get(at)) path.unshift(names.get(at));
    console.error(
      `${crate.name} (under app/crates/) must not depend on ${names.get(id)}: ${path.join(" → ")}`,
    );
    failed = true;
  }
}

if (failed) process.exit(1);
