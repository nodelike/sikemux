import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";

const STALE_TMP_MS = 60 * 60 * 1000;
const LOCK_POLL_MS = 250;

export function pidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    return process.kill(pid, 0);
  } catch (err) {
    return err?.code === "EPERM";
  }
}

function readLockPid(lockPath) {
  try {
    const raw = readFileSync(lockPath, "utf8").trim();
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    return Number(parsed.pid) || null;
  } catch {
    return null;
  }
}

function tryCleanStaleLock(lockPath) {
  const pid = readLockPid(lockPath);
  if (pid !== null && pidAlive(pid)) return false;
  // Ignore brand-new lock files still being written by another process.
  const st = statSync(lockPath, { throwIfNoEntry: false });
  if (!st) return true;
  if (pid === null && Date.now() - st.mtimeMs < 2000) return false;
  const stale = `${lockPath}.stale-${process.pid}-${Date.now()}`;
  try {
    renameSync(lockPath, stale);
    rmSync(stale, { force: true });
    return true;
  } catch {
    return false;
  }
}

export function tryAcquireLock(lockPath, meta = {}, heldPaths = null) {
  mkdirSync(dirname(lockPath), { recursive: true });
  const payload = JSON.stringify({
    pid: process.pid,
    startedAt: Date.now(),
    ...meta,
  });
  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      writeFileSync(lockPath, payload, { flag: "wx" });
      if (heldPaths) heldPaths.add(lockPath);
      return {
        path: lockPath,
        release() {
          if (heldPaths) heldPaths.delete(lockPath);
          rmSync(lockPath, { force: true });
        },
      };
    } catch (err) {
      if (err?.code !== "EEXIST") throw err;
      if (!tryCleanStaleLock(lockPath)) return null;
    }
  }
  return null;
}

export async function acquireLock(
  lockPath,
  meta = {},
  { heldPaths = null, onWait = null, pollMs = LOCK_POLL_MS } = {},
) {
  for (let told = false; ;) {
    const lock = tryAcquireLock(lockPath, meta, heldPaths);
    if (lock) return lock;
    if (!told && onWait) {
      onWait(readLockPid(lockPath));
      told = true;
    }
    await new Promise((resolveTick) => setTimeout(resolveTick, pollMs));
  }
}

export async function acquireBuildSlot(
  buildsRoot,
  maxSlots,
  { heldPaths = null, meta = {}, onWait = null } = {},
) {
  mkdirSync(buildsRoot, { recursive: true });
  const count = Math.max(1, maxSlots);
  for (let told = false; ;) {
    for (let index = 0; index < count; index += 1) {
      const lockPath = join(buildsRoot, `slot-${index}.lock`);
      const lock = tryAcquireLock(
        lockPath,
        { ...meta, slot: index },
        heldPaths,
      );
      if (lock) {
        return {
          index,
          dir: join(buildsRoot, `slot-${index}`),
          release: lock.release,
        };
      }
    }
    if (!told && onWait) {
      onWait(count);
      told = true;
    }
    await new Promise((resolveTick) => setTimeout(resolveTick, 1000));
  }
}

export function copyFast(source, target) {
  rmSync(target, { recursive: true, force: true });
  mkdirSync(dirname(target), { recursive: true });
  if (process.platform === "darwin") {
    const res = spawnSync("cp", ["-c", "-R", "-p", source, target], {
      stdio: "ignore",
    });
    if (res.status === 0) return;
  } else if (process.platform === "linux") {
    const res = spawnSync("cp", ["-a", "--reflink=auto", source, target], {
      stdio: "ignore",
    });
    if (res.status === 0) return;
  }
  cpSync(source, target, { recursive: true, preserveTimestamps: true });
}

export function binCacheKey(commit, env = process.env) {
  const rustflags = [
    env.RUSTFLAGS ?? "",
    env.CARGO_ENCODED_RUSTFLAGS ?? "",
    env.CARGO_BUILD_RUSTFLAGS ?? "",
  ].join("\0");
  if (rustflags === "\0\0") return commit;
  const suffix = createHash("sha256")
    .update(rustflags)
    .digest("hex")
    .slice(0, 8);
  return `${commit}-${suffix}`;
}

export function binCacheEntryDir(home, platform, key) {
  return join(home, "bins", platform, key);
}

export function binCacheLockPath(home, platform, key) {
  return join(home, "bins", ".locks", `${platform}-${key}.lock`);
}

export function readValidBinCache(entryDir, requiredPaths) {
  const manifestPath = join(entryDir, "manifest.json");
  if (!existsSync(manifestPath)) return null;
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch {
    return null;
  }
  for (const rel of requiredPaths) {
    if (!existsSync(join(entryDir, rel))) return null;
  }
  try {
    const now = new Date();
    utimesSync(entryDir, now, now);
  } catch {
    // Best-effort LRU touch.
  }
  return manifest;
}

export function acquireBinLease(home, platform, key, heldPaths = null) {
  const leaseDir = join(home, "bins", ".leases");
  mkdirSync(leaseDir, { recursive: true });
  const leasePath = join(
    leaseDir,
    `${platform}-${key}-${process.pid}-${Date.now()}`,
  );
  writeFileSync(leasePath, String(process.pid));
  if (heldPaths) heldPaths.add(leasePath);
  return {
    path: leasePath,
    release() {
      if (heldPaths) heldPaths.delete(leasePath);
      rmSync(leasePath, { force: true });
    },
  };
}

function activeLeaseKeys(home, platform) {
  const leaseDir = join(home, "bins", ".leases");
  const active = new Set();
  if (!existsSync(leaseDir)) return active;
  const prefix = `${platform}-`;
  for (const name of readdirSync(leaseDir)) {
    const full = join(leaseDir, name);
    const parts = name.split("-");
    const pid = Number(parts[parts.length - 2]);
    if (!pidAlive(pid)) {
      rmSync(full, { force: true });
      continue;
    }
    if (name.startsWith(prefix)) {
      // Format: <platform>-<key>-<pid>-<ts>
      const key = parts.slice(1, -2).join("-");
      if (key) active.add(key);
    }
  }
  return active;
}

export function publishBinCacheAtomic(
  home,
  platform,
  key,
  files,
  manifest,
  heldPaths = null,
) {
  const platformDir = join(home, "bins", platform);
  mkdirSync(platformDir, { recursive: true });
  const finalDir = join(platformDir, key);
  const stagingDir = join(
    platformDir,
    `.tmp-${key}-${process.pid}-${Date.now()}`,
  );
  mkdirSync(stagingDir, { recursive: true });
  if (heldPaths) heldPaths.add(stagingDir);
  try {
    for (const { source, target } of files) {
      copyFast(source, join(stagingDir, target));
    }
    writeFileSync(
      join(stagingDir, "manifest.json"),
      JSON.stringify({ ...manifest, publishedAt: Date.now() }, null, 2),
    );
    if (existsSync(finalDir)) {
      const displaced = join(
        platformDir,
        `.old-${key}-${process.pid}-${Date.now()}`,
      );
      try {
        renameSync(finalDir, displaced);
        renameSync(stagingDir, finalDir);
        rmSync(displaced, { recursive: true, force: true });
      } catch {
        rmSync(stagingDir, { recursive: true, force: true });
      }
    } else {
      renameSync(stagingDir, finalDir);
    }
  } finally {
    if (heldPaths) heldPaths.delete(stagingDir);
    rmSync(stagingDir, { recursive: true, force: true });
  }
  return finalDir;
}

export function pruneBinCache(home, platform, keepCount, currentKey = null) {
  const platformDir = join(home, "bins", platform);
  if (!existsSync(platformDir)) return;
  const leased = activeLeaseKeys(home, platform);
  const now = Date.now();
  const entries = [];
  for (const name of readdirSync(platformDir)) {
    const full = join(platformDir, name);
    const st = statSync(full, { throwIfNoEntry: false });
    if (!st) continue;
    if (name.startsWith(".tmp-") || name.startsWith(".old-")) {
      if (now - st.mtimeMs > STALE_TMP_MS) {
        rmSync(full, { recursive: true, force: true });
      }
      continue;
    }
    if (name.startsWith(".")) continue;
    entries.push({ name, full, mtimeMs: st.mtimeMs });
  }
  entries.sort((a, b) => b.mtimeMs - a.mtimeMs);
  for (const entry of entries.slice(keepCount)) {
    if (entry.name === currentKey || leased.has(entry.name)) continue;
    const lockPath = binCacheLockPath(home, platform, entry.name);
    if (existsSync(lockPath)) {
      const pid = readLockPid(lockPath);
      if (pid && pidAlive(pid)) continue;
    }
    rmSync(entry.full, { recursive: true, force: true });
  }
}

export function lockfileDigest(dir) {
  const lockfile = join(dir, "pnpm-lock.yaml");
  if (!existsSync(lockfile)) return null;
  return createHash("sha256")
    .update(readFileSync(lockfile))
    .digest("hex")
    .slice(0, 16);
}

export function hasMatchingNodeModules(dir) {
  const digest = lockfileDigest(dir);
  if (!digest) return false;
  const stamp = join(dir, "node_modules/.shots-lock-sha");
  if (!existsSync(stamp)) return false;
  try {
    return readFileSync(stamp, "utf8").trim() === digest;
  } catch {
    return false;
  }
}

export function writeNodeModulesStamp(dir) {
  const digest = lockfileDigest(dir);
  const nm = join(dir, "node_modules");
  if (!digest || !existsSync(nm)) return;
  writeFileSync(join(nm, ".shots-lock-sha"), `${digest}\n`);
}

const TRANSIENT_RM_CODES = new Set(["ENOTEMPTY", "EBUSY", "EPERM"]);

export function removeTempDir(
  dir,
  { warn = null, maxPasses = 3, maxRetries = 5, retryDelay = 100 } = {},
) {
  let lastErr = null;
  for (let pass = 0; pass < maxPasses; pass += 1) {
    try {
      // Node's rmSync retries rmdir on ENOTEMPTY without re-reading the directory,
      // so a fresh rmSync pass is needed to unlink files written mid-removal.
      rmSync(dir, { recursive: true, force: true, maxRetries, retryDelay });
      return true;
    } catch (err) {
      if (err?.code === "ENOENT") return true;
      lastErr = err;
      if (!TRANSIENT_RM_CODES.has(err?.code)) break;
    }
  }
  if (lastErr && warn) {
    const detail = lastErr.code ?? lastErr.message ?? String(lastErr);
    warn(`warning: failed to remove temp dir ${dir} (${detail}); continuing`);
  }
  return false;
}
