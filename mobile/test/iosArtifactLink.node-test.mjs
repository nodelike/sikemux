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

function runArtifactLinkCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-artifact-link-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Chat", "Transcript", "ArtifactLink.swift"),
        join(ios, "Sikemux", "Chat", "Transcript", "ServiceMark.swift"),
        join(ios, "Sikemux", "Calls", "CallLine.swift"),
        join(ios, "Tests", "ArtifactLinkCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "an artifact link in an iOS answer or ask keeps the artifact it opens",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runArtifactLinkCheck(), "ok");
  },
);
