#!/usr/bin/env node

import { spawn, spawnSync } from "node:child_process";
import {
  readFileSync,
  constants,
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readlinkSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { appMetadata } from "./app-metadata.mjs";
import {
  signalProcessTree,
  stopProcessTree,
  withoutTerminalSession,
  coreSocket,
} from "./dev-process.mjs";

const onMac = process.platform === "darwin";
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const debug = join(root, "target", "debug");
const appBinary = join(debug, "sikemux");
const bundle = join(debug, "Sikemux Dev.app");
const contents = join(bundle, "Contents");
const macos = join(contents, "MacOS");
const launchedApp = onMac ? join(macos, "sikemux") : appBinary;
const coreApp = join(contents, "Helpers", "Sikemux Core.app");
const ownCore = onMac
  ? join(coreApp, "Contents", "MacOS", "sikemux-host")
  : join(debug, "sikemux-host");
// Where a release links its core beside the app.
const coreLink = join(macos, "sikemux-host");
const notchApp = join(contents, "Helpers", "Sikemux Notch.app");
const socket = coreSocket("core.dev.sock");
const appHelpers = ["sikemux-voice", "sikemux-sim", "sikemux-desktop"];

function fail(message) {
  console.error(message);
  process.exit(1);
}

function run(command, args) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit" });
  if (result.status !== 0) process.exit(result.status ?? 1);
}

function buildApp() {
  run("cargo", [
    "build",
    "--manifest-path",
    "app/Cargo.toml",
    "--bin",
    "sikemux",
  ]);
}

function icon(resources) {
  const source = join(root, "brand", "icon", "icon-dev-rounded-1024.png");
  const target = join(resources, "AppIcon.icns");
  if (
    existsSync(target) &&
    statSync(target).mtimeMs >= statSync(source).mtimeMs
  )
    return;
  const iconset = join(tmpdir(), `sikemux-dev-${process.pid}.iconset`);
  mkdirSync(iconset, { recursive: true });
  for (const size of [16, 32, 128, 256, 512]) {
    for (const [scale, suffix] of [
      [1, ""],
      [2, "@2x"],
    ]) {
      const pixels = String(size * scale);
      run("sips", [
        "-z",
        pixels,
        pixels,
        source,
        "--out",
        join(iconset, `icon_${size}x${size}${suffix}.png`),
      ]);
    }
  }
  run("iconutil", ["-c", "icns", iconset, "-o", target]);
  rmSync(iconset, { recursive: true, force: true });
}

function built(name) {
  const path = join(debug, name);
  if (!existsSync(path)) fail(`${path} is missing; run pnpm core:dev`);
  return path;
}

// A binary written over in place while it runs, such as a dev core that outlives the
// window, is killed by macOS when it next starts, so each lands as a new file instead.
function put(from, to) {
  const fresh = `${to}.${process.pid}.new`;
  copyFileSync(from, fresh, constants.COPYFILE_FICLONE);
  renameSync(fresh, to);
}

// Laid out as a release is, with the core and the notch each in an app of its own under
// Contents/Helpers: the core tells the window from an agent's `sikemux` command by the bundle
// each runs from, which would be the same bundle if the core sat beside the window.
function assemble() {
  const app = appMetadata();
  const dev = {
    identifier: app["dev-identifier"],
    productName: app["dev-name"],
  };
  const resources = join(contents, "Resources");
  mkdirSync(macos, { recursive: true });
  mkdirSync(resources, { recursive: true });
  mkdirSync(dirname(ownCore), { recursive: true });
  put(appBinary, join(macos, "sikemux"));
  for (const helper of appHelpers) put(built(helper), join(macos, helper));
  put(built("sikemux-host"), ownCore);
  writeFileSync(
    join(coreApp, "Contents", "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Sikemux Core</string>
  <key>CFBundleIdentifier</key><string>${dev.identifier}.core</string>
  <key>CFBundleExecutable</key><string>sikemux-host</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSUIElement</key><true/>
</dict></plist>
`,
  );
  rmSync(coreLink, { force: true });
  symlinkSync(appMetadata()["core-link"], coreLink);
  rmSync(notchApp, { recursive: true, force: true });
  run("cp", ["-cR", built("Sikemux Notch Dev.app"), notchApp]);
  icon(resources);
  writeFileSync(
    join(contents, "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>${dev.productName}</string>
  <key>CFBundleDisplayName</key><string>${dev.productName}</string>
  <key>CFBundleIdentifier</key><string>${dev.identifier}</string>
  <key>CFBundleExecutable</key><string>sikemux</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>${app["minimum-macos"]}</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
`,
  );
}

function executable(pid) {
  if (!onMac) {
    try {
      return readlinkSync(`/proc/${pid}/exe`).replace(/ \(deleted\)$/, "");
    } catch {
      return "";
    }
  }
  const result = spawnSync("ps", ["-p", String(pid), "-o", "comm="], {
    encoding: "utf8",
  });
  return result.stdout.trim();
}

function holdsAny(pid, links) {
  try {
    return readdirSync(`/proc/${pid}/fd`).some((fd) =>
      links.has(readlinkSync(`/proc/${pid}/fd/${fd}`)),
    );
  } catch {
    return false;
  }
}

function socketHolders() {
  if (onMac) {
    const holders = spawnSync("/usr/sbin/lsof", ["-t", socket], {
      encoding: "utf8",
    });
    return (holders.stdout ?? "").split("\n").filter(Boolean);
  }
  const links = new Set(
    readFileSync("/proc/net/unix", "utf8")
      .split("\n")
      .filter((line) => line.endsWith(` ${socket}`))
      .map((line) => `socket:[${line.trim().split(/\s+/)[6]}]`),
  );
  return readdirSync("/proc").filter(
    (name) => /^\d+$/.test(name) && holdsAny(name, links),
  );
}

// Another build's core on the dev socket would be asked to replace itself with this one.
function otherCore() {
  if (!existsSync(socket)) return null;
  for (const pid of socketHolders()) {
    const path = executable(pid);
    if (path.endsWith("/sikemux-host") && path !== ownCore && path !== coreLink)
      return { pid, path };
  }
  return null;
}

// Kept from the caller: SIKEMUX_LAUNCH_BEHIND opens the window behind the app in use, and
// SIKEMUX_AGENT_SEARCH=path keeps a sandboxed run's core to the agent CLIs on its PATH, and
// SIKEMUX_GPUI_DRIVE* let a window built with the drive feature be driven over a socket.
const CALLER_OPTIONS = [
  "SIKEMUX_LAUNCH_BEHIND",
  "SIKEMUX_AGENT_SEARCH",
  "SIKEMUX_GPUI_DRIVE",
  "SIKEMUX_GPUI_DRIVE_BEHIND",
  "SIKEMUX_GPUI_DRIVE_MOTION",
  "SIKEMUX_GPUI_DRIVE_WHATS_NEW",
];

// What the build compiles in when it is given them, which a checkout keeps in .env.
const COMPILED_SECRETS = [
  "BITBUCKET_OAUTH_SECRET",
  "JIRA_OAUTH_SECRET",
  "VERCEL_OAUTH_SECRET",
  "KLIPY_API_KEY",
];

function loadCompiledSecrets() {
  const kept = existsSync(join(root, ".env"))
    ? readFileSync(join(root, ".env"), "utf8")
    : "";
  for (const key of COMPILED_SECRETS) {
    const line = kept.match(new RegExp(`^${key}=(.*)$`, "m"));
    if (line && !process.env[key]) process.env[key] = line[1];
  }
}

function appEnvironment(runId) {
  const env = withoutTerminalSession(process.env);
  for (const key of CALLER_OPTIONS)
    if (process.env[key]) env[key] = process.env[key];
  env.SIKEMUX_DEV_RUN_ID = runId;
  return env;
}

function listProcesses() {
  if (!onMac) return [];
  const result = spawnSync("ps", ["-A", "-o", "pid=,comm="], {
    encoding: "utf8",
  });
  if (result.status !== 0) return [];
  return (result.stdout ?? "")
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const space = line.indexOf(" ");
      if (space <= 0) return null;
      const pid = Number(line.slice(0, space));
      const comm = line.slice(space + 1).trim();
      return Number.isSafeInteger(pid) ? { pid, comm } : null;
    })
    .filter(Boolean);
}

function processHasTag(pid, runId) {
  const result = spawnSync("ps", ["eww", "-o", "command=", "-p", String(pid)], {
    encoding: "utf8",
  });
  return (result.stdout ?? "").includes(`SIKEMUX_DEV_RUN_ID=${runId}`);
}

async function stopHelperBundles(runId, { includeCore }) {
  if (!onMac) return;
  const helperPrefixes = [
    `${notchApp}/Contents/MacOS/`,
    ...appHelpers.map((helper) => join(macos, helper)),
  ];
  if (includeCore) helperPrefixes.push(`${coreApp}/Contents/MacOS/`);
  const candidates = listProcesses().filter(({ pid, comm }) => {
    if (pid === process.pid) return false;
    if (helperPrefixes.some((prefix) => comm.startsWith(prefix))) return true;
    return comm.startsWith(`${bundle}/Contents/`) && processHasTag(pid, runId);
  });
  await Promise.all(
    candidates.map(({ pid }) => {
      try {
        process.kill(pid, "SIGTERM");
      } catch {
        return;
      }
      return new Promise((resolveStop) => setTimeout(resolveStop, 250)).then(
        () => {
          try {
            process.kill(pid, "SIGKILL");
          } catch {
            // Already exited.
          }
        },
      );
    }),
  );
}

function runningApp() {
  const listing = spawnSync("pgrep", ["-f", `^${launchedApp}$`], {
    encoding: "utf8",
  });
  return listing.stdout.trim().split("\n").filter(Boolean)[0] ?? null;
}

function refusal() {
  const running = runningApp();
  if (running)
    return `Sikemux Dev is already running from this checkout (PID ${running}). Quit it before running make dev again.`;
  const other = otherCore();
  if (other)
    return `Another Sikemux Dev's core runs on ${socket} (PID ${other.pid}, ${other.path}). Quit that Sikemux Dev and run make dev-stop in its checkout first.`;
  return null;
}

async function runDevGpui() {
  const before = refusal();
  if (before) {
    console.error(before);
    return 1;
  }
  loadCompiledSecrets();
  run("pnpm", ["core:dev"]);
  buildApp();
  const refused = refusal();
  if (refused) {
    console.error(refused);
    return 1;
  }
  if (onMac) assemble();

  const runId = `${process.pid}-${Date.now()}`;
  const child = spawn(launchedApp, [], {
    cwd: root,
    detached: true,
    env: appEnvironment(runId),
    stdio: "inherit",
  });
  let requested = null;
  const handlers = new Map();
  for (const [signal, code] of [
    ["SIGHUP", 129],
    ["SIGINT", 130],
    ["SIGTERM", 143],
  ]) {
    const handler = () => {
      if (requested !== null) return;
      requested = code;
      signalProcessTree(child.pid, signal);
    };
    handlers.set(signal, handler);
    process.on(signal, handler);
  }
  const outcome = await new Promise((resolveExit, rejectExit) => {
    child.once("error", rejectExit);
    child.once("exit", (code, signal) => resolveExit({ code, signal }));
  });
  for (const [signal, handler] of handlers) process.off(signal, handler);
  await stopProcessTree(child.pid);
  await stopHelperBundles(runId, { includeCore: requested !== null });
  if (requested !== null) return requested;
  if (outcome.code !== null) return outcome.code;
  return outcome.signal ? 1 : 0;
}

process.exitCode = await runDevGpui();
