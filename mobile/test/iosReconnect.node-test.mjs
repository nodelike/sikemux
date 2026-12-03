import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const ios = fileURLToPath(new URL("../ios/", import.meta.url));

const swiftAvailable =
  process.platform === "darwin" &&
  spawnSync("xcrun", ["--find", "swiftc"]).status === 0;

function runIosReconnectCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-reconnect-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Core", "RaceTimeout.swift"),
        join(ios, "Tests", "ReconnectCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "bounds un-cancellable UniFFI calls in iOS raceTimeout",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runIosReconnectCheck(), "ok");
  },
);
