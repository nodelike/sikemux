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

function runIosVoiceCaptureCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-voice-capture-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-swift-version",
        "6",
        "-warnings-as-errors",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Voice", "VoiceWire.swift"),
        join(ios, "Sikemux", "Chat", "Composer", "Voice", "VoiceDictationEngine.swift"),
        join(ios, "Sikemux", "Voice", "VoiceAudioTap.swift"),
        join(ios, "Tests", "VoiceCaptureCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "runs AVAudioNodeTapBlock off the main thread under Swift 6 strict concurrency",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runIosVoiceCaptureCheck(), "ok");
  },
);
