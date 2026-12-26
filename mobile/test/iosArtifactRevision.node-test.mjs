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

function runArtifactRevisionCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-artifact-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Artifacts", "ArtifactItem.swift"),
        join(ios, "Sikemux", "Artifacts", "ArtifactAssetCache.swift"),
        join(ios, "Tests", "ArtifactRevisionCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "shows an artifact overwritten in place as its new version",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runArtifactRevisionCheck(), "ok");
  },
);
