#!/usr/bin/env node

import { chmodSync, copyFileSync, mkdirSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { building, markRebuilt, root } from "./lib/build.mjs";

const { fail, run, hostTriple, finishHelper } = building("Desktop helper");

const args = process.argv.slice(2);
const dev = args.includes("--dev");
const name = "sikemux-desktop";
const target = hostTriple();
const isMac = target.includes("apple-darwin");
const isWindows = target.includes("windows");
const exeSuffix = isWindows ? ".exe" : "";

const cargoArgs = ["build", "-p", "sikemux-desktop-helper", "--bin", name];
if (!dev) {
  cargoArgs.push("--release", "--locked");
}

run("cargo", cargoArgs);

const profile = dev ? "debug" : "release";
const built = join(root, "target", profile, `${name}${exeSuffix}`);

let destination;
if (isMac) {
  destination = finishHelper(built, name, target, { dev });
} else {
  destination = dev
    ? join(root, "target", "debug", `${name}${exeSuffix}`)
    : join(root, "packaging", "binaries", `${name}-${target}${exeSuffix}`);
  mkdirSync(dirname(destination), { recursive: true });
  if (!dev) markRebuilt(dirname(destination));
  if (built !== destination) {
    copyFileSync(built, destination);
  }
  if (!isWindows) {
    chmodSync(destination, 0o755);
    if (!dev) {
      run("strip", [destination]);
    }
  }
  const version = run(destination, ["--version"], { capture: true });
  if (!version.startsWith(name)) {
    fail(`unexpected --version output: ${version}`);
  }
}

const size = (statSync(destination).size / 1024 / 1024).toFixed(2);
console.log(
  `✓ ${name} ready: ${destination.slice(root.length + 1)} (${size} MB)`,
);
