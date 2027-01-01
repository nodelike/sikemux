#!/usr/bin/env node
/*
 * Takes before/after pictures of a landed commit on throwaway data (stand-in Claude, real core):
 * no account, no paired device, no signed-in simulator. Builds run concurrently in pooled checkouts
 * (~/Library/Caches/com.nodelike.sikemux/shots/builds/slot-*) and cache per-commit binaries in
 * ~/Library/Caches/com.nodelike.sikemux/shots/bins; only the short macOS capture + compare step
 * serializes on the global capture queue.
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
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import {
  basename,
  isAbsolute,
  join,
  parse,
  relative,
  resolve,
} from "node:path";
import { parseArgs } from "node:util";

import { stopProcessTree } from "./dev-process.mjs";
import {
  acquireBinLease,
  acquireBuildSlot,
  acquireLock,
  binCacheEntryDir,
  binCacheKey,
  binCacheLockPath,
  copyFast,
  hasMatchingNodeModules,
  pidAlive,
  pruneBinCache,
  publishBinCacheAtomic,
  readValidBinCache,
  removeTempDir,
  tryAcquireLock,
  writeNodeModulesStamp,
} from "./lib/shots-cache.mjs";
import {
  fetchCommitArgs,
  guardCheckout,
  hasCommit,
  isShallowRepo,
  SAFE_SHOOTER,
} from "./lib/shots-checkout.mjs";
import { filmEnv } from "./lib/shots-env.mjs";

const HELP = `Usage:
  node scripts/shots.mjs mac <commit> <scene>...            snap steps of film/scenes/<scene>.film on throwaway core
  node scripts/shots.mjs mac <commit> --scene-file <path>   snap a local or scratch .film file against <commit> (repeatable)
  node scripts/shots.mjs phone <commit>                     native Android showcase (mobile/android/), prints sim calls
  node scripts/shots.mjs iphone <commit>                    native iPhone showcase (-SikemuxShowcase, Debug only), prints sim calls
  node scripts/shots.mjs phone|iphone <commit> --compare    write compare.html once pictures are in <out>/after
  [--out <folder>]  default ~/Library/Caches/com.nodelike.sikemux/shots/out/<commit>

Notes:
  - Builds run concurrently in ~/Library/Caches/com.nodelike.sikemux/shots/builds/ and reuse cached per-commit binaries; only Mac capture + compare holds the global queue lock.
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
const PLATFORMS = { mac: runMac, phone: runPhone, iphone: runIphone };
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
const tryGit = (cwd, ...args) => {
  try {
    return execFileSync("git", args, {
      cwd,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
};
const store = resolve(here, git(here, "rev-parse", "--git-common-dir"));
const commit = git(here, "rev-parse", "--verify", `${wanted}^{commit}`);
function resolveShotsHome() {
  const raw = process.env.SIKEMUX_SHOTS_HOME?.trim();
  if (!raw) {
    return join(homedir(), "Library/Caches/com.nodelike.sikemux/shots");
  }
  if (!isAbsolute(raw)) {
    console.error(
      `invalid SIKEMUX_SHOTS_HOME (must be an absolute path): ${raw}`,
    );
    process.exit(2);
  }
  const normalized = resolve(raw);
  const fsRoot = parse(normalized).root;
  const userHome = resolve(homedir());
  if (normalized === fsRoot || normalized === userHome) {
    console.error(
      `invalid SIKEMUX_SHOTS_HOME (refusing unsafe root): ${normalized}`,
    );
    process.exit(2);
  }
  try {
    const st = lstatSync(normalized);
    if (st.isSymbolicLink()) {
      console.error(
        `invalid SIKEMUX_SHOTS_HOME (must not be a symlink): ${normalized}`,
      );
      process.exit(2);
    }
    if (!st.isDirectory()) {
      console.error(
        `invalid SIKEMUX_SHOTS_HOME (must be a directory): ${normalized}`,
      );
      process.exit(2);
    }
  } catch (err) {
    if (err?.code !== "ENOENT") {
      console.error(
        `invalid SIKEMUX_SHOTS_HOME (${err?.message ?? err}): ${normalized}`,
      );
      process.exit(2);
    }
  }
  return normalized;
}

const home = resolveShotsHome();
const buildsRoot = join(home, "builds");
const captureCheckout = join(home, "capture");
const kept = join(home, "last", platform);
const out = resolve(options.out ?? join(home, "out", commit.slice(0, 10)));

const SCENE_TIMEOUT_MS =
  Number(process.env.SIKEMUX_SHOT_TIMEOUT_MS) || 5 * 60 * 1000;
const PHONE_TIMEOUT_MS =
  Number(process.env.SIKEMUX_SHOT_TIMEOUT_MS) || 10 * 60 * 1000;
const BUILD_SLOTS = Math.max(
  1,
  Number(process.env.SIKEMUX_SHOT_BUILD_SLOTS) || 2,
);
const BINS_KEEP = Math.max(1, Number(process.env.SIKEMUX_SHOT_BINS_KEEP) || 4);
const NO_CACHE = process.env.SIKEMUX_SHOT_NO_CACHE === "1";
const OUT_KEEP = 10;
const DERIVED_DATA_IDLE_MS = 7 * 24 * 60 * 60 * 1000;
const SECONDARY_SLOT_IDLE_MS = 6 * 60 * 60 * 1000;
const LEGACY_CHECKOUT_IDLE_MS = 24 * 60 * 60 * 1000;
const STALE_TEMP_IDLE_MS = 24 * 60 * 60 * 1000;

const MAC_REQUIRED_BINS = [
  "sikemux-host",
  "sikemux-fake-claude",
  "sikemux-fake-acp-agent",
  "sikemux-fake-codex",
  "examples/film",
];
const PHONE_REQUIRED_BINS = ["app.apk", "showcase.json"];
const IPHONE_REQUIRED_BINS = ["Sikemux.app", "showcase.json"];

const activeChildren = new Set();
const activeWorkDirs = new Set();
const heldPaths = new Set();
let stopping = false;

const say = (text) => console.error(`\x1b[35m›\x1b[0m ${text}`);

function cleanupFiles() {
  for (const work of activeWorkDirs) {
    removeTempDir(work, { warn: say });
  }
  activeWorkDirs.clear();
  for (const path of heldPaths) {
    try {
      rmSync(path, { recursive: true, force: true });
    } catch {
      // Best-effort cleanup of locks and queue files on exit.
    }
  }
  heldPaths.clear();
}

process.on("exit", cleanupFiles);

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

async function run(
  command,
  args,
  cwd,
  env = {},
  { timeoutMs = 0, replaceEnv = false } = {},
) {
  const started = Date.now();
  const child = spawn(command, args, {
    cwd,
    stdio: "inherit",
    detached: true,
    env: replaceEnv ? env : { ...process.env, ...env },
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

/** One Mac capture at a time, in order of arrival: shares shots/queue with older shooters. */
async function takeCaptureTurn() {
  const queue = join(home, "queue");
  const mine = `${Date.now()}-${process.pid}`;
  mkdirSync(queue, { recursive: true });
  const turnPath = join(queue, mine);
  writeFileSync(turnPath, "");
  heldPaths.add(turnPath);
  for (let told = false; ; told = true) {
    const ahead = readdirSync(queue)
      .filter((turn) => turn < mine)
      .filter((turn) => {
        const alive = pidAlive(Number(turn.split("-")[1]));
        if (!alive) rmSync(join(queue, turn), { force: true });
        return alive;
      });
    if (!ahead.length) {
      return {
        release() {
          heldPaths.delete(turnPath);
          rmSync(turnPath, { force: true });
        },
      };
    }
    if (!told)
      say(
        `waiting for the screenshot capture queue, ${ahead.length} ahead of this run`,
      );
    await new Promise((resolveTick) => setTimeout(resolveTick, 1000));
  }
}

function hasLiveQueueEntry() {
  const queue = join(home, "queue");
  if (!existsSync(queue)) return false;
  return readdirSync(queue).some((turn) =>
    pidAlive(Number(turn.split("-")[1])),
  );
}

const cargoPathFor = (dir) => ({
  PATH: `${join(dir, "scripts/bin")}:${process.env.PATH}`,
});

async function moveTo(dir, rev, { label = dir, checkIphone = false } = {}) {
  if (isShallowRepo(here)) {
    say(
      `warning: ${store} is shallow (.git/shallow exists), so git disables --shared alternates; fetching missing commits into ${dir}. Run \`git fetch --unshallow origin\` in the main repo to restore shared clones.`,
    );
  }
  if (!existsSync(join(dir, ".git"))) {
    mkdirSync(join(dir, ".."), { recursive: true });
    say(`making pictures checkout at ${label}`);
    await run(
      "git",
      ["clone", "--quiet", "--shared", "--no-checkout", store, dir],
      home,
    );
  }
  guardCheckout(dir);
  if (!hasCommit(dir, rev)) {
    say(`fetching ${rev.slice(0, 10)} into ${label}`);
    await run("git", fetchCommitArgs(here, rev), dir);
  }
  await run(
    "git",
    ["checkout", "--quiet", "--force", "--detach", rev],
    dir,
    SAFE_SHOOTER,
  );
  if (git(dir, "status", "--porcelain", "--untracked-files=all"))
    await run("git", ["clean", "-fdq"], dir);
  if (
    checkIphone &&
    !existsSync(join(dir, "mobile/ios/Sikemux/Core/Showcase.swift"))
  ) {
    console.error(
      `${rev.slice(0, 10)} has no iPhone showcase mode, which came in 4819b46d8; take this commit's pictures on phone instead`,
    );
    process.exit(1);
  }
}

async function ensurePnpmInstall(dir) {
  if (hasMatchingNodeModules(dir)) return 0;
  const elapsed = await run(
    "pnpm",
    ["install", "--silent", "--frozen-lockfile", "--prefer-offline"],
    dir,
  );
  writeNodeModulesStamp(dir);
  return elapsed;
}

const scenePathIn = (dir, scene) =>
  scene.path ?? join(dir, `film/scenes/${scene.name}.film`);

/** Whether a scene signs in to the film's local accounts API, which runs from `server/`. */
function sceneSignsIn(scene) {
  const content = scene.path
    ? readFileSync(scene.path, "utf8")
    : tryGit(here, "show", `${commit}:film/scenes/${scene.name}.film`);
  return content ? /^(signed-in|host)\b/m.test(content) : false;
}

function serverReadyForManifest(manifest, expectedServerTree) {
  if (!manifest?.manifestCheckout || !manifest?.serverTree) return false;
  if (expectedServerTree && manifest.serverTree !== expectedServerTree)
    return false;
  if (
    !existsSync(
      join(manifest.manifestCheckout, "server/api/dev/film-account.ts"),
    )
  )
    return false;
  if (!existsSync(join(manifest.manifestCheckout, "server/node_modules")))
    return false;
  return (
    tryGit(manifest.manifestCheckout, "rev-parse", "HEAD:server") ===
    manifest.serverTree
  );
}

async function prepareMacBinaries(side, needsServer) {
  const key = binCacheKey(commit);
  const entryDir = binCacheEntryDir(home, "mac", key);
  const expectedServerTree = needsServer
    ? tryGit(here, "rev-parse", `${commit}:server`)
    : null;

  const tryHit = () => {
    if (NO_CACHE) return null;
    const manifest = readValidBinCache(entryDir, MAC_REQUIRED_BINS);
    if (!manifest) return null;
    let serverSlot = null;
    if (needsServer) {
      if (!manifest.manifestCheckout) return null;
      const slotLock = tryAcquireLock(
        `${manifest.manifestCheckout}.lock`,
        { platform: "mac", commit, serverLease: true },
        heldPaths,
      );
      if (!slotLock) return null;
      if (!serverReadyForManifest(manifest, expectedServerTree)) {
        slotLock.release();
        return null;
      }
      serverSlot = slotLock;
    }
    const lease = acquireBinLease(home, "mac", key, heldPaths);
    if (!readValidBinCache(entryDir, MAC_REQUIRED_BINS)) {
      lease.release();
      serverSlot?.release();
      return null;
    }
    return { binDir: entryDir, key, lease, serverSlot, cached: true };
  };

  const fastHit = tryHit();
  if (fastHit) {
    say(
      `${side}: reused cached mac binaries for ${commit.slice(0, 10)} (0s build)`,
    );
    return fastHit;
  }

  const commitLock = await acquireLock(
    binCacheLockPath(home, "mac", key),
    { platform: "mac", commit },
    {
      heldPaths,
      onWait: () =>
        say(
          `waiting for another worker building mac binaries for ${commit.slice(0, 10)}`,
        ),
    },
  );
  try {
    const afterWaitHit = tryHit();
    if (afterWaitHit) {
      say(
        `${side}: reused cached mac binaries for ${commit.slice(0, 10)} after peer build (0s build)`,
      );
      return afterWaitHit;
    }

    const slot = await acquireBuildSlot(buildsRoot, BUILD_SLOTS, {
      heldPaths,
      meta: { platform: "mac", commit },
      onWait: (count) =>
        say(
          `waiting for a build slot (${count} busy); capture queue stays unblocked`,
        ),
    });
    let keepSlotForServer = false;
    try {
      await moveTo(slot.dir, commit, { label: `build slot-${slot.index}` });
      const env = cargoPathFor(slot.dir);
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
          slot.dir,
          env,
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
          slot.dir,
          env,
        )) +
        (needsServer ? await ensurePnpmInstall(join(slot.dir, "server")) : 0);
      say(`${side}: built in ${Math.round(built)} s (slot ${slot.index})`);

      const builtBin = join(slot.dir, "target/debug");
      const serverTree = tryGit(slot.dir, "rev-parse", "HEAD:server");
      publishBinCacheAtomic(
        home,
        "mac",
        key,
        MAC_REQUIRED_BINS.map((rel) => ({
          source: join(builtBin, rel),
          target: rel,
        })),
        { commit, manifestCheckout: slot.dir, serverTree },
        heldPaths,
      );
      const lease = acquireBinLease(home, "mac", key, heldPaths);
      trimTarget(slot.dir, slot.index === 0 ? 12 : 8);
      // film embeds CARGO_MANIFEST_DIR/../server/api at compile time; keep this slot pinned
      // only for the short capture window when a scene actually boots the local accounts API.
      if (needsServer) {
        keepSlotForServer = true;
        return {
          binDir: entryDir,
          key,
          lease,
          serverSlot: slot,
          cached: false,
        };
      }
      return { binDir: entryDir, key, lease, serverSlot: null, cached: false };
    } finally {
      if (!keepSlotForServer) slot.release();
    }
  } finally {
    commitLock.release();
  }
}

async function runMac(side) {
  const needsServer = macScenes.some(sceneSignsIn);
  const prepared = await prepareMacBinaries(side, needsServer);
  try {
    const captureLock = await takeCaptureTurn();
    const lockStarted = Date.now();
    try {
      rmSync(out, { recursive: true, force: true });
      mkdirSync(out, { recursive: true });
      await moveTo(captureCheckout, commit, { label: "capture checkout" });
      const captureStarted = Date.now();
      for (const scene of macScenes) {
        const work = mkdtempSync(join(tmpdir(), "sxshot"));
        activeWorkDirs.add(work);
        // The film puts run/bin first on its cores' PATH. Builds older than its own stand-in `open`
        // would let a signed-out agent CLI open its sign-in page in the person's browser.
        mkdirSync(join(work, "run/bin"), { recursive: true });
        writeFileSync(join(work, "run/bin/open"), "#!/bin/sh\nexit 0\n", {
          mode: 0o755,
        });
        // macOS /etc/zshrc resets HISTFILE and SAVEHIST after env inheritance; .zlogin runs after
        // /etc/zshrc and prevents exiting login zsh shells from writing .zsh_history mid-cleanup.
        mkdirSync(join(work, "run/home"), { recursive: true });
        for (const rel of [
          "config",
          "xdg/config",
          "xdg/data",
          "xdg/cache",
          "xdg/state",
        ]) {
          mkdirSync(join(work, rel), { recursive: true });
        }
        writeFileSync(
          join(work, "run/home/.zlogin"),
          "unset HISTFILE\nSAVEHIST=0\n",
        );
        try {
          const filmArgs = [
            scenePathIn(captureCheckout, scene),
            ...(scene.path
              ? ["--scenes-dir", join(captureCheckout, "film/scenes")]
              : []),
            "--core",
            join(prepared.binDir, "sikemux-host"),
            "--claude",
            join(prepared.binDir, "sikemux-fake-claude"),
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
            join(prepared.binDir, "examples/film"),
            filmArgs,
            captureCheckout,
            filmEnv(work),
            { timeoutMs: SCENE_TIMEOUT_MS, replaceEnv: true },
          );
        } finally {
          activeWorkDirs.delete(work);
          removeTempDir(work, { warn: say });
        }
      }
      compare();
      const captureSec = (Date.now() - captureStarted) / 1000;
      const lockHeldSec = (Date.now() - lockStarted) / 1000;
      say(
        `${side}: captured in ${Math.round(captureSec)} s (capture lock held ${Math.round(lockHeldSec)} s)`,
      );
      say(`wrote ${join(out, "compare.html")}`);
    } finally {
      captureLock.release();
    }
  } finally {
    prepared.lease.release();
    prepared.serverSlot?.release();
    pruneBinCache(home, "mac", BINS_KEEP, prepared.key);
    pruneOldShots();
    pruneIdleBuildSlots();
  }
}

const androidApps = join(here, "mobile/android/app/build/shots");
const iphoneApps = join(here, "mobile/ios/build/shots");
const showcaseData = join(out, "showcase.json");

async function preparePhoneArtifact(
  side,
  targetPlatform,
  requiredFiles,
  buildFn,
) {
  const key = binCacheKey(commit);
  const entryDir = binCacheEntryDir(home, targetPlatform, key);

  const tryHit = () => {
    if (NO_CACHE) return null;
    if (!readValidBinCache(entryDir, requiredFiles)) return null;
    const lease = acquireBinLease(home, targetPlatform, key, heldPaths);
    if (!readValidBinCache(entryDir, requiredFiles)) {
      lease.release();
      return null;
    }
    return { entryDir, key, lease };
  };

  const fastHit = tryHit();
  if (fastHit) {
    say(
      `${side}: reused cached ${targetPlatform} build for ${commit.slice(0, 10)} (0s build)`,
    );
    return fastHit;
  }

  const commitLock = await acquireLock(
    binCacheLockPath(home, targetPlatform, key),
    { platform: targetPlatform, commit },
    {
      heldPaths,
      onWait: () =>
        say(
          `waiting for another worker building ${targetPlatform} for ${commit.slice(0, 10)}`,
        ),
    },
  );
  try {
    const afterWaitHit = tryHit();
    if (afterWaitHit) {
      say(
        `${side}: reused cached ${targetPlatform} build for ${commit.slice(0, 10)} after peer build (0s build)`,
      );
      return afterWaitHit;
    }

    const slot = await acquireBuildSlot(buildsRoot, BUILD_SLOTS, {
      heldPaths,
      meta: { platform: targetPlatform, commit },
      onWait: (count) => say(`waiting for a build slot (${count} busy)`),
    });
    try {
      await moveTo(slot.dir, commit, {
        label: `build slot-${slot.index}`,
        checkIphone: targetPlatform === "iphone",
      });
      const files = await buildFn(slot);
      publishBinCacheAtomic(
        home,
        targetPlatform,
        key,
        files,
        { commit },
        heldPaths,
      );
      const lease = acquireBinLease(home, targetPlatform, key, heldPaths);
      trimTarget(slot.dir, slot.index === 0 ? 12 : 8);
      return { entryDir, key, lease };
    } finally {
      slot.release();
    }
  } finally {
    commitLock.release();
  }
}

async function runPhone(side) {
  const prepared = await preparePhoneArtifact(
    side,
    "phone",
    PHONE_REQUIRED_BINS,
    async (slot) => {
      const android = join(slot.dir, "mobile/android");
      const env = cargoPathFor(slot.dir);
      const built =
        (await ensurePnpmInstall(slot.dir)) +
        (await run(
          "mobile/android/scripts/build-core.sh",
          ["--abis", "arm64-v8a"],
          slot.dir,
          env,
        )) +
        (await run(
          "./gradlew",
          [":app:assembleDevDebug", "-PabiFilters=arm64-v8a", "--no-daemon"],
          android,
          env,
          { timeoutMs: PHONE_TIMEOUT_MS },
        ));
      say(`${side}: built in ${Math.round(built)} s (slot ${slot.index})`);
      const stageShowcase = join(android, "app/build/shots-showcase.json");
      await run(
        "node",
        ["showcase/export.mjs", stageShowcase],
        join(slot.dir, "mobile"),
        env,
      );
      return [
        {
          source: join(
            android,
            "app/build/outputs/apk/dev/debug/app-dev-arm64-v8a-debug.apk",
          ),
          target: "app.apk",
        },
        { source: stageShowcase, target: "showcase.json" },
      ];
    },
  );
  try {
    rmSync(out, { recursive: true, force: true });
    mkdirSync(out, { recursive: true });
    copyFast(join(prepared.entryDir, "showcase.json"), showcaseData);
    mkdirSync(androidApps, { recursive: true });
    copyFast(
      join(prepared.entryDir, "app.apk"),
      join(androidApps, `${side}.apk`),
    );
    androidSteps();
  } finally {
    prepared.lease.release();
    pruneBinCache(home, "phone", BINS_KEEP, prepared.key);
    pruneOldShots();
    pruneIdleBuildSlots();
  }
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

async function runIphone(side) {
  const prepared = await preparePhoneArtifact(
    side,
    "iphone",
    IPHONE_REQUIRED_BINS,
    async (slot) => {
      const ios = join(slot.dir, "mobile/ios");
      const env = cargoPathFor(slot.dir);
      const built =
        (await ensurePnpmInstall(slot.dir)) +
        (await run("scripts/build-core.sh", ["--sim-only"], ios, env)) +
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
      say(`${side}: built in ${Math.round(built)} s (slot ${slot.index})`);
      const stageShowcase = join(ios, "build/shots-showcase.json");
      await run(
        "node",
        ["showcase/export.mjs", stageShowcase],
        join(slot.dir, "mobile"),
        env,
      );
      return [
        {
          source: join(
            ios,
            "build/derived/Build/Products/Debug-iphonesimulator/Sikemux.app",
          ),
          target: "Sikemux.app",
        },
        { source: stageShowcase, target: "showcase.json" },
      ];
    },
  );
  try {
    rmSync(out, { recursive: true, force: true });
    mkdirSync(out, { recursive: true });
    copyFast(join(prepared.entryDir, "showcase.json"), showcaseData);
    mkdirSync(iphoneApps, { recursive: true });
    copyFast(
      join(prepared.entryDir, "Sikemux.app"),
      join(iphoneApps, `${side}.app`),
    );
    iphoneSteps();
  } finally {
    prepared.lease.release();
    pruneBinCache(home, "iphone", BINS_KEEP, prepared.key);
    pruneOldShots();
    pruneIdleBuildSlots();
  }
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
      removeTempDir(runDir.path, { warn: say });
    }
  }
  const tempRoot = tmpdir();
  for (const name of readdirSync(tempRoot)) {
    if (!name.startsWith("sxshot")) continue;
    const path = join(tempRoot, name);
    if (activeWorkDirs.has(path)) continue;
    const mtime = statSync(path, { throwIfNoEntry: false })?.mtimeMs ?? 0;
    if (Date.now() - mtime > STALE_TEMP_IDLE_MS) {
      removeTempDir(path, { warn: say });
    }
  }
}

function pruneIdleBuildSlots() {
  const now = Date.now();
  if (existsSync(buildsRoot)) {
    for (const name of readdirSync(buildsRoot)) {
      if (!name.startsWith("slot-") || name.endsWith(".lock")) continue;
      const index = Number(name.slice("slot-".length));
      const slotDir = join(buildsRoot, name);
      const lock = tryAcquireLock(
        join(buildsRoot, `${name}.lock`),
        { prune: true },
        heldPaths,
      );
      if (!lock) continue;
      try {
        const derived = join(slotDir, "mobile/ios/build/derived");
        if (platform !== "iphone" && existsSync(derived)) {
          const mtime =
            statSync(derived, { throwIfNoEntry: false })?.mtimeMs ?? 0;
          if (now - mtime > DERIVED_DATA_IDLE_MS) {
            rmSync(derived, { recursive: true, force: true });
          }
        }
        if (index > 0) {
          const target = join(slotDir, "target");
          const mtime =
            statSync(target, { throwIfNoEntry: false })?.mtimeMs ?? 0;
          if (existsSync(target) && now - mtime > SECONDARY_SLOT_IDLE_MS) {
            rmSync(target, { recursive: true, force: true });
          }
        }
      } finally {
        lock.release();
      }
    }
  }
  // Keep legacy shots/checkout/.git/shots-hooks intact for old-shooter guards, and only reclaim
  // its target/ when completely idle and no shooter is active in shots/queue.
  const legacyTarget = join(home, "checkout/target");
  if (!hasLiveQueueEntry() && existsSync(legacyTarget)) {
    const mtime =
      statSync(legacyTarget, { throwIfNoEntry: false })?.mtimeMs ?? 0;
    if (now - mtime > LEGACY_CHECKOUT_IDLE_MS) {
      rmSync(legacyTarget, { recursive: true, force: true });
    }
  }
}

function trimTarget(dir, maxGb = 12) {
  const target = join(dir, "target");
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
        String(maxGb),
      ],
      { cwd: here, encoding: "utf8" },
    );
    const line = result.stdout?.trim();
    if (line) say(line);
    return;
  }
  const host = [
    join(dir, "target/debug/sikemux-host"),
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

say(`after: ${commit.slice(0, 10)}`);
await PLATFORMS[platform]("after");
