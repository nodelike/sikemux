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

function runIosVoiceWireCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-voice-wire-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Voice", "VoiceWire.swift"),
        join(ios, "Tests", "VoiceWireCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "decodes VoiceDictationResult, surfaces core errors, and scales perceptual RMS on iOS",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runIosVoiceWireCheck(), "ok");
  },
);
