#!/usr/bin/env node
/*
 * Takes before/after pictures of a landed commit on throwaway data (stand-in Claude, real core):
 * no account, no paired device, no signed-in simulator. Builds incrementally in a single shared
 * checkout (~/Library/Caches/com.nodelike.sikemux/shots), one run at a time, so take shots after
 * landing rather than from your own checkout.
 *
 * The "before" of each picture is the last shot taken under the same scene name (keep scene names
 * stable when changing how something looks). Keep fixture data what a real core folded (showcase's
 * recorded chats or scene replies played through the core), never hand-drawn rows.
 *
 *   node scripts/shots.mjs mac <commit> <scene>...            snap steps of film/scenes/<scene>.film
 *   node scripts/shots.mjs mac <commit> --scene-file <path>   snap a local or scratch .film file (repeatable)
 *   node scripts/shots.mjs phone <commit>                     native Android showcase (mobile/android/), prints sim calls
 *   node scripts/shots.mjs iphone <commit>                    native iPhone showcase (-SikemuxShowcase, Debug only), prints sim calls
 *   node scripts/shots.mjs phone|iphone <commit> --compare    stacks before/after once pictures are in <out>/after
 *     [--out <folder>]   default ~/Library/Caches/com.nodelike.sikemux/shots/out/<commit>
 *
 * Writes compare.html beside the pictures, each pair stacked at full width, for page_show.
 */
import { execFileSync, spawn, spawnSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { basename, join, relative, resolve } from "node:path";
import { parseArgs } from "node:util";

import { stopProcessTree } from "./dev-process.mjs";
import {
  fetchCommitArgs,
  guardCheckout,
  hasCommit,
  isShallowRepo,
  SAFE_SHOOTER,
} from "./lib/shots-checkout.mjs";

const HELP = `Usage:
  node scripts/shots.mjs mac <commit> <scene>...            snap steps of film/scenes/<scene>.film on throwaway core
  node scripts/shots.mjs mac <commit> --scene-file <path>   snap a local or scratch .film file against <commit> (repeatable)
  node scripts/shots.mjs phone <commit>                     native Android showcase (mobile/android/), prints sim calls
  node scripts/shots.mjs iphone <commit>                    native iPhone showcase (-SikemuxShowcase, Debug only), prints sim calls
  node scripts/shots.mjs phone|iphone <commit> --compare    write compare.html once pictures are in <out>/after
  [--out <folder>]  default ~/Library/Caches/com.nodelike.sikemux/shots/out/<commit>

Notes:
  - Builds incrementally in ~/Library/Caches/com.nodelike.sikemux/shots after landing (one run at a time).
  - "Before" is the last picture under the same scene name; keep scene names stable for visual changes.
  - --scene-file shoots an uncommitted/scratch .film file without touching committed "before" baselines; relative fixtures resolve beside the file and fall back to film/scenes/.
  - Use real-core folded data (recorded showcase chats or film scene replies), never hand-drawn rows.
  - Writes compare.html beside the pictures for page_show.`;

const { values: options, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    out: { type: "string" },
    compare: { type: "boolean" },
    "scene-file": { type: "string", multiple: true },
    help: { type: "boolean", short: "h" },
  },
});
if (options.help) {
  console.log(HELP);
  process.exit(0);
}
const [platform, wanted, ...scenes] = positionals;
const sceneFiles = options["scene-file"] ?? [];
const PLATFORMS = { mac: shootMac, phone: shootPhone, iphone: buildIphone };
if (sceneFiles.length > 0 && platform !== "mac") {
  console.error("--scene-file is only supported for mac");
  process.exit(2);
}
if (
  !PLATFORMS[platform] ||
  !wanted ||
  (scenes.length === 0 && sceneFiles.length === 0 && platform === "mac")
) {
  console.error(
    "usage: node scripts/shots.mjs mac <commit> [<scene>...] [--scene-file <path>...] | phone|iphone <commit> [--compare] [--out <folder>]",
  );
  process.exit(2);
}

const macScenes = [];
if (platform === "mac") {
  const seenNames = new Set();
  for (const scene of scenes) {
    if (seenNames.has(scene)) {
      console.error(`duplicate scene name: ${scene}`);
      process.exit(2);
    }
    seenNames.add(scene);
    macScenes.push({ name: scene, path: null, external: false });
  }
  for (const rawPath of sceneFiles) {
    const filePath = resolve(rawPath);
    if (!existsSync(filePath)) {
      console.error(`--scene-file not found: ${rawPath}`);
      process.exit(2);
    }
    if (!statSync(filePath).isFile()) {
      console.error(`--scene-file is not a file: ${rawPath}`);
      process.exit(2);
    }
    const name = basename(filePath, ".film");
    if (!name || name === "." || name === "..") {
      console.error(`--scene-file has an invalid name: ${rawPath}`);
      process.exit(2);
    }
    if (seenNames.has(name)) {
      console.error(`duplicate scene name: ${name}`);
      process.exit(2);
    }
    seenNames.add(name);
    macScenes.push({ name, path: filePath, external: true });
  }
}

const here = resolve(import.meta.dirname, "..");
const git = (cwd, ...args) =>
  execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
const store = resolve(here, git(here, "rev-parse", "--git-common-dir"));
const commit = git(here, "rev-parse", "--verify", `${wanted}^{commit}`);
const home = join(homedir(), "Library/Caches/com.nodelike.sikemux/shots");
const checkout = join(home, "checkout");
const kept = join(home, "last", platform);
const out = resolve(options.out ?? join(home, "out", commit.slice(0, 10)));

const SCENE_TIMEOUT_MS =
  Number(process.env.SIKEMUX_SHOT_TIMEOUT_MS) || 5 * 60 * 1000;
const PHONE_TIMEOUT_MS =
  Number(process.env.SIKEMUX_SHOT_TIMEOUT_MS) || 10 * 60 * 1000;
const OUT_KEEP = 10;
const DERIVED_DATA_IDLE_MS = 7 * 24 * 60 * 60 * 1000;
const STALE_TEMP_IDLE_MS = 24 * 60 * 60 * 1000;

const activeChildren = new Set();
const activeWorkDirs = new Set();
let queueTurnPath = null;
let stopping = false;

function cleanupFiles() {
  for (const work of activeWorkDirs) {
    rmSync(work, {
      recursive: true,
      force: true,
      maxRetries: 10,
      retryDelay: 100,
    });
  }
  activeWorkDirs.clear();
  if (queueTurnPath) {
    rmSync(queueTurnPath, { force: true });
    queueTurnPath = null;
  }
}

for (const [signal, code] of [
  ["SIGHUP", 129],
  ["SIGINT", 130],
  ["SIGTERM", 143],
]) {
  process.on(signal, async () => {
    if (stopping) return;
    stopping = true;
    await Promise.all(
      [...activeChildren].map((pid) => stopProcessTree(pid).catch(() => {})),
    );
    activeChildren.clear();
    cleanupFiles();
    process.exit(code);
  });
}

const say = (text) => console.error(`\x1b[35m›\x1b[0m ${text}`);
async function run(command, args, cwd, env = {}, { timeoutMs = 0 } = {}) {
  const started = Date.now();
  const child = spawn(command, args, {
    cwd,
    stdio: "inherit",
    detached: true,
    env: { ...process.env, ...env },
  });
  if (child.pid) activeChildren.add(child.pid);
  let timedOut = false;
  let timer = null;
  if (timeoutMs > 0) {
    timer = setTimeout(() => {
      timedOut = true;
      if (child.pid) stopProcessTree(child.pid).catch(() => {});
    }, timeoutMs);
  }
  let outcome;
  try {
    outcome = await new Promise((resolveExit, rejectExit) => {
      child.once("error", rejectExit);
      child.once("exit", (code, signal) => resolveExit({ code, signal }));
    });
  } finally {
    if (timer) clearTimeout(timer);
    if (child.pid) {
      activeChildren.delete(child.pid);
      await stopProcessTree(child.pid).catch(() => {});
    }
  }
  if (timedOut) {
    throw new Error(
      `${command} ${args.join(" ")} timed out after ${Math.round(timeoutMs / 1000)}s`,
    );
  }
  if (outcome.code === 75) {
    console.error(
      `${command} waits its turn on this Mac; run this again when Sikemux says it may start`,
    );
    process.exit(75);
  }
  if (outcome.code !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed in ${cwd}`);
  }
  return (Date.now() - started) / 1000;
}

function running(pid) {
  try {
    return process.kill(pid, 0);
  } catch {
    return false;
  }
}

/** One shooter at a time, in order of arrival: the checkout and its builds are shared. */
async function takeTurn() {
  const queue = join(home, "queue");
  const mine = `${Date.now()}-${process.pid}`;
  mkdirSync(queue, { recursive: true });
  queueTurnPath = join(queue, mine);
  writeFileSync(queueTurnPath, "");
  process.on("exit", cleanupFiles);
  for (let told = false; ; told = true) {
    const ahead = readdirSync(queue)
      .filter((turn) => turn < mine)
      .filter((turn) => {
        const alive = running(Number(turn.split("-")[1]));
        if (!alive) rmSync(join(queue, turn), { force: true });
        return alive;
      });
    if (!ahead.length) return;
    if (!told)
      say(
        `waiting for the pictures checkout, ${ahead.length} ahead of this run`,
      );
    await new Promise((resolveTick) => setTimeout(resolveTick, 1000));
  }
}

async function moveTo(rev) {
  if (isShallowRepo(here)) {
    say(
      `warning: ${store} is shallow (.git/shallow exists), so git disables --shared alternates; fetching missing commits into ${checkout}. Run \`git fetch --unshallow origin\` in the main repo to restore shared clones.`,
    );
  }
  if (!existsSync(join(checkout, ".git"))) {
    say(
      `making the pictures checkout at ${checkout}; its first build is a cold one`,
    );
    await run(
      "git",
      ["clone", "--quiet", "--shared", "--no-checkout", store, checkout],
      home,
    );
  }
  guardCheckout(checkout);
  if (!hasCommit(checkout, rev)) {
    say(`fetching ${rev.slice(0, 10)} into ${checkout}`);
    await run("git", fetchCommitArgs(here, rev), checkout);
  }
  await run(
    "git",
    ["checkout", "--quiet", "--force", "--detach", rev],
    checkout,
    SAFE_SHOOTER,
  );
  if (git(checkout, "status", "--porcelain", "--untracked-files=all"))
    await run("git", ["clean", "-fdq"], checkout);
  if (
    platform === "iphone" &&
    !existsSync(join(checkout, "mobile/ios/Sikemux/Core/Showcase.swift"))
  ) {
    console.error(
      `${rev.slice(0, 10)} has no iPhone showcase mode, which came in 4819b46d8; take this commit's pictures on phone instead`,
    );
    process.exit(1);
  }
}

const cargoPath = {
  PATH: `${join(checkout, "scripts/bin")}:${process.env.PATH}`,
};

const scenePath = (scene) =>
  scene.path ?? join(checkout, `film/scenes/${scene.name}.film`);

/** Whether a scene signs in to the film's local accounts API, which runs from `server/`. */
const signsIn = (scene) =>
  /^(signed-in|host)\b/m.test(readFileSync(scenePath(scene), "utf8"));

async function shootMac(side) {
  const built =
    (await run(
      "cargo",
      [
        "build",
        "--quiet",
        "-p",
        "sikemux-host",
        "-p",
        "sikemux-core",
        "--bin",
        "sikemux-host",
        "--bin",
        "sikemux-fake-claude",
        "--bin",
        "sikemux-fake-acp-agent",
        "--bin",
        "sikemux-fake-codex",
        "--features",
        "sikemux-core/host-addresses-file,sikemux-host/stand-in-sign-ins",
      ],
      checkout,
      cargoPath,
    )) +
    (await run(
      "cargo",
      [
        "build",
        "--quiet",
        "--manifest-path",
        "app/Cargo.toml",
        "--example",
        "film",
        "--features",
        "drive",
      ],
      checkout,
      cargoPath,
    )) +
    (macScenes.some(signsIn)
      ? await run(
          "pnpm",
          ["install", "--silent", "--frozen-lockfile", "--prefer-offline"],
          join(checkout, "server"),
        )
      : 0);
  say(`${side}: built in ${Math.round(built)} s`);
  const bin = join(checkout, "target/debug");
  for (const scene of macScenes) {
    const work = mkdtempSync(join(tmpdir(), "sxshot"));
    activeWorkDirs.add(work);
    // The film puts run/bin first on its cores' PATH. Builds older than its own stand-in `open`
    // would let a signed-out agent CLI open its sign-in page in the person's browser.
    mkdirSync(join(work, "run/bin"), { recursive: true });
    writeFileSync(join(work, "run/bin/open"), "#!/bin/sh\nexit 0\n", {
      mode: 0o755,
    });
    try {
      const filmArgs = [
        scenePath(scene),
        ...(scene.path ? ["--scenes-dir", join(checkout, "film/scenes")] : []),
        "--core",
        join(bin, "sikemux-host"),
        "--claude",
        join(bin, "sikemux-fake-claude"),
        "--work",
        join(work, "run"),
        "--lockup",
        "brand/wordmark/lockup-white-2048.png",
        "--world",
        "film/world.json",
        "--stills",
        "",
        "--out",
        join(out, side, scene.name),
      ];
      await run(
        join(bin, "examples/film"),
        filmArgs,
        checkout,
        { SIKEMUX_CONFIG_DIR: join(work, "config") },
        { timeoutMs: SCENE_TIMEOUT_MS },
      );
    } finally {
      activeWorkDirs.delete(work);
      rmSync(work, {
        recursive: true,
        force: true,
        maxRetries: 10,
        retryDelay: 100,
      });
    }
  }
}

const androidApps = join(here, "mobile/android/app/build/shots");

async function shootPhone(side) {
  const android = join(checkout, "mobile/android");
  const built =
    (await run(
      "pnpm",
      ["install", "--silent", "--frozen-lockfile", "--prefer-offline"],
      checkout,
    )) +
    (await run(
      "mobile/android/scripts/build-core.sh",
      ["--abis", "arm64-v8a"],
      checkout,
      cargoPath,
    )) +
    (await run(
      "./gradlew",
      [":app:assembleDevDebug", "-PabiFilters=arm64-v8a", "--no-daemon"],
      android,
      cargoPath,
      { timeoutMs: PHONE_TIMEOUT_MS },
    ));
  say(`${side}: built in ${Math.round(built)} s`);
  if (!existsSync(showcaseData))
    await run(
      "node",
      ["showcase/export.mjs", showcaseData],
      join(checkout, "mobile"),
      cargoPath,
    );
  mkdirSync(androidApps, { recursive: true });
  rmSync(join(androidApps, `${side}.apk`), { force: true });
  cpSync(
    join(
      android,
      "app/build/outputs/apk/dev/debug/app-dev-arm64-v8a-debug.apk",
    ),
    join(androidApps, `${side}.apk`),
  );
}

function androidSteps() {
  console.log(`The app is built. Take each picture with the sim tool:
  sim attach
  sim install ${relative(here, join(androidApps, "after.apk"))}
  sim launch com.nodelike.sikemux.mobile.dev
  (or pass showcase extras via ShowcaseHarness: --ez showcase true --es showcase_scene home|chat|asks|artifacts|settings)
  sim screenshot, saving the picture as ${relative(here, join(out, "after"))}/<name>.jpg
then run this again with --compare for compare.html; a picture keeps its name across commits to have a before.`);
}

/** sim install takes an app only from inside the caller's project, so it is copied into its ignored build folder. */
const iphoneApps = join(here, "mobile/ios/build/shots");
const showcaseData = join(out, "showcase.json");

async function buildIphone(side) {
  const ios = join(checkout, "mobile/ios");
  const built =
    (await run(
      "pnpm",
      ["install", "--silent", "--frozen-lockfile", "--prefer-offline"],
      checkout,
    )) +
    (await run("scripts/build-core.sh", ["--sim-only"], ios)) +
    (await run("xcodegen", ["generate", "--quiet"], ios)) +
    (await run(
      "xcodebuild",
      [
        "-quiet",
        "-project",
        "Sikemux.xcodeproj",
        "-scheme",
        "Sikemux",
        "-configuration",
        "Debug",
        "-destination",
        "generic/platform=iOS Simulator",
        "-derivedDataPath",
        "build/derived",
        "ARCHS=arm64",
        "CODE_SIGNING_ALLOWED=NO",
        "build",
      ],
      ios,
    ));
  say(`${side}: built in ${Math.round(built)} s`);
  if (!existsSync(showcaseData))
    await run(
      "node",
      ["showcase/export.mjs", showcaseData],
      join(checkout, "mobile"),
      cargoPath,
    );
  mkdirSync(iphoneApps, { recursive: true });
  rmSync(join(iphoneApps, `${side}.app`), { recursive: true, force: true });
  await run(
    "cp",
    [
      "-R",
      join(
        ios,
        "build/derived/Build/Products/Debug-iphonesimulator/Sikemux.app",
      ),
      join(iphoneApps, `${side}.app`),
    ],
    here,
  );
}

function iphoneSteps() {
  const core = JSON.parse(readFileSync(showcaseData, "utf8")).paired[0]?.core;
  console.log(`The app is built. Take each picture with the sim tool:
  sim attach
  sim install ${relative(here, join(iphoneApps, "after.app"))}
  sim launch com.nodelike.sikemux.mobile.dev arguments: ["-SikemuxShowcase", "${showcaseData}", "-SikemuxShowcaseOpen", "sikemux-dev://device/${core}"]
  sim screenshot, saving the picture as ${relative(here, join(out, "after"))}/<name>.jpg
then run this again with --compare for compare.html; a picture keeps its name across commits to have a before. -SikemuxShowcaseOpen takes any of the app's links, such as sikemux-dev://device/${core}/chat/<agent>; the agents are in ${showcaseData}.`);
}

function pictures(folder) {
  if (!existsSync(folder)) return [];
  return readdirSync(folder).flatMap((name) => {
    const path = join(folder, name);
    if (statSync(path).isDirectory()) return pictures(path);
    return /\.(png|jpg)$/.test(name) ? [path] : [];
  });
}

function compare() {
  const after = pictures(join(out, "after"))
    .map((path) => relative(join(out, "after"), path))
    .sort();
  const externalScenes = new Set(
    macScenes.filter((scene) => scene.external).map((scene) => scene.name),
  );
  const isExternal = (name) => externalScenes.has(name.split(/[/\\]/)[0]);
  if (!existsSync(join(out, "before"))) {
    for (const name of after) {
      if (!isExternal(name) && existsSync(join(kept, name)))
        cpSync(join(kept, name), join(out, "before", name));
    }
  }
  for (const name of after) {
    if (!isExternal(name)) cpSync(join(out, "after", name), join(kept, name));
  }
  const pairs = after
    .map((name) => {
      const before = existsSync(join(out, "before", name))
        ? `<img src="before/${name}">`
        : "<p>No before: no picture was taken under this name yet.</p>";
      return `<h2>${name}</h2><h3>Before</h3>${before}<h3>After</h3><img src="after/${name}">`;
    })
    .join("\n");
  const title = git(here, "log", "-1", "--format=%h %s", commit)
    .slice(0, 120)
    .replace(/[<&]/g, "");
  writeFileSync(
    join(out, "compare.html"),
    `<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Before and after</title>
<style>body{margin:24px;background:#111;color:#ddd;font:14px system-ui}img{width:100%;display:block}h2{margin-top:40px}h3{color:#999;font-weight:500}</style>
<h1>${title}</h1>\n${pairs}\n`,
  );
}

function pruneOldShots() {
  const outRoot = join(home, "out");
  if (existsSync(outRoot)) {
    const runs = readdirSync(outRoot)
      .map((name) => {
        const path = join(outRoot, name);
        const mtime = statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? 0;
        return { path, mtime };
      })
      .sort((a, b) => b.mtime - a.mtime);
    for (const runDir of runs.slice(OUT_KEEP)) {
      if (resolve(runDir.path) === out) continue;
      rmSync(runDir.path, { recursive: true, force: true });
    }
  }
  const derived = join(checkout, "mobile/ios/build/derived");
  if (platform !== "iphone" && existsSync(derived)) {
    const mtime = statSync(derived, { throwIfNoEntry: false })?.mtimeMs ?? 0;
    if (Date.now() - mtime > DERIVED_DATA_IDLE_MS) {
      rmSync(derived, { recursive: true, force: true });
    }
  }
  const tempRoot = tmpdir();
  for (const name of readdirSync(tempRoot)) {
    if (!name.startsWith("sxshot")) continue;
    const path = join(tempRoot, name);
    if (activeWorkDirs.has(path)) continue;
    const mtime = statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? 0;
    if (Date.now() - mtime > STALE_TEMP_IDLE_MS) {
      rmSync(path, { recursive: true, force: true });
    }
  }
}

function trimTarget() {
  const target = join(checkout, "target");
  if (!existsSync(target)) return;
  const pruner = join(here, "scripts/prune-rust-caches.sh");
  if (existsSync(pruner)) {
    const result = spawnSync(
      pruner,
      [
        "--local-only",
        "--local-target",
        target,
        "--max-age-hours",
        "24",
        "--max-gb",
        "12",
      ],
      { cwd: here, encoding: "utf8" },
    );
    const line = result.stdout?.trim();
    if (line) say(line);
    return;
  }
  const host = [
    join(checkout, "target/debug/sikemux-host"),
    join(here, "target/debug/sikemux-host"),
  ].find((candidate) => existsSync(candidate));
  if (!host) return;
  const result = spawnSync(host, ["prune-target", "--throttled", target], {
    cwd: here,
    encoding: "utf8",
  });
  const line = result.stdout?.trim();
  if (line && !line.startsWith("Freed 0.0 GB")) say(line);
}

if (options.compare && platform !== "mac") {
  compare();
  say(`wrote ${join(out, "compare.html")}`);
  process.exit(0);
}
await takeTurn();
rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
say(`after: ${commit.slice(0, 10)}`);
await moveTo(commit);
try {
  await PLATFORMS[platform]("after");
} finally {
  trimTarget();
  pruneOldShots();
}
if (platform === "iphone") {
  iphoneSteps();
} else if (platform === "phone") {
  androidSteps();
} else {
  compare();
  say(`wrote ${join(out, "compare.html")}`);
}
