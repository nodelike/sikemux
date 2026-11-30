import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";

import { versionCode } from "../scripts/version-code.mjs";

const root = resolve(import.meta.dirname, "../..");

test("versionCode encodes nightly and stable releases monotonically", () => {
  assert.equal(versionCode("0.5.0-nightly.3", "0.5.0"), 500003);
  assert.equal(versionCode("0.5.0", "0.5.0"), 500999);
  assert.equal(versionCode("0.2.1-nightly.1", "0.2.1"), 201001);
  assert.equal(versionCode("0.2.1", "0.2.1"), 201999);
  assert.throws(() => versionCode("0.5.0-beta.1", "0.5.0"));
  assert.throws(() => versionCode("0.5.1-nightly.1", "0.5.0"));
  assert.throws(() => versionCode("0.5.0-nightly.999", "0.5.0"));
});

test("NightlyUpdater cert pin and manifest URL match mobile-release.yml", () => {
  const updater = readFileSync(
    join(
      root,
      "mobile/android/app/src/main/java/com/nodelike/sikemux/updates/NightlyUpdater.kt",
    ),
    "utf8",
  );
  const workflow = readFileSync(
    join(root, ".github/workflows/mobile-release.yml"),
    "utf8",
  );

  const certInApp = /PINNED_UPLOAD_CERT_SHA256\s*=\s*"([0-9a-f]{64})"/i.exec(
    updater,
  )?.[1];
  const certInWorkflow = /UPLOAD_CERT_SHA256:\s*([0-9a-f]{64})/i.exec(
    workflow,
  )?.[1];
  assert.ok(certInApp, "NightlyUpdater.kt must pin PINNED_UPLOAD_CERT_SHA256");
  assert.equal(certInApp, certInWorkflow);

  const manifestUrl = /DEFAULT_MANIFEST_URL\s*=\s*"([^"]+)"/.exec(
    updater,
  )?.[1];
  assert.equal(
    manifestUrl,
    "https://github.com/nodelike/sikemux/releases/download/nightly/nightly-android.json",
  );
  assert.ok(
    workflow.includes("gh release upload nightly dist/nightly-android.json --clobber"),
    "mobile-release.yml must upload dist/nightly-android.json to the nightly release",
  );
  assert.ok(
    workflow.includes(":app:bundleProdPlay"),
    "mobile-release.yml must build the Play AAB with the play buildType",
  );
  const playManifest = readFileSync(
    join(root, "mobile/android/app/src/play/AndroidManifest.xml"),
    "utf8",
  );
  assert.match(
    playManifest,
    /REQUEST_INSTALL_PACKAGES[\s\S]*tools:node="remove"/,
    "play AndroidManifest.xml must remove REQUEST_INSTALL_PACKAGES for Google Play",
  );
});

test("write-nightly-manifest.mjs produces the exact schema NightlyUpdater decodes", () => {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-nightly-manifest-"));
  try {
    const apk = join(dir, "Sikemux_0.2.1-nightly.4_android.apk");
    const out = join(dir, "nightly-android.json");
    const bytes = Buffer.from("signed-apk-fixture");
    writeFileSync(apk, bytes);

    execFileSync(
      process.execPath,
      [
        join(root, "mobile/android/scripts/write-nightly-manifest.mjs"),
        "--version",
        "0.2.1-nightly.4",
        "--version-code",
        "201004",
        "--commit",
        "abcdef1",
        "--apk",
        apk,
        "--apk-url",
        "https://github.com/nodelike/sikemux/releases/download/mobile-v0.2.1-nightly.4/Sikemux_0.2.1-nightly.4_android.apk",
        "--notes",
        "• Native Android nightly.",
        "--out",
        out,
      ],
      { stdio: "pipe" },
    );

    const manifest = JSON.parse(readFileSync(out, "utf8"));
    assert.deepEqual(manifest, {
      version: "0.2.1-nightly.4",
      versionCode: 201004,
      commit: "abcdef1",
      apkUrl:
        "https://github.com/nodelike/sikemux/releases/download/mobile-v0.2.1-nightly.4/Sikemux_0.2.1-nightly.4_android.apk",
      sha256: createHash("sha256").update(bytes).digest("hex"),
      sizeBytes: bytes.length,
      notes: "• Native Android nightly.",
      minVersion: null,
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("mobile-ci.yml watches every native Android and iOS build input", () => {
  const ci = readFileSync(
    join(root, ".github/workflows/mobile-ci.yml"),
    "utf8",
  );
  for (const required of [
    '"mobile/**"',
    '"crates/sikemux-mobile/**"',
    '"crates/sikemux-wire/**"',
    '"crates/sikemux-client/**"',
    "scripts/generate-wire-types.mjs",
    "scripts/generate-android-buddies.mjs",
    "scripts/generate-android-icons.mjs",
    "scripts/generate-notch-icons.mjs",
    ".github/workflows/mobile-ci.yml",
    ".github/workflows/mobile-release.yml",
  ]) {
    assert.ok(ci.includes(required), `mobile-ci.yml paths missing ${required}`);
  }
  assert.ok(
    !ci.includes("mobile-update.yml"),
    "mobile-ci.yml should not reference retired mobile-update.yml",
  );
});

test("phone-core.py script inputs all exist", () => {
  const output = execFileSync(
    "python3",
    [join(root, "mobile/scripts/phone-core.py"), "--key"],
    { cwd: root, encoding: "utf8" },
  );
  assert.match(output.trim(), /^[0-9a-f]{16}-/);
});

test("testflight-release.mjs resolves its relocated play-release.mjs import", async () => {
  await assert.doesNotReject(import("../ios/scripts/testflight-release.mjs"));
});
