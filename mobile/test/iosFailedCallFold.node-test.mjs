import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { emitPhoneAndGlanceSwift } from "../../scripts/wire/emit-swift.mjs";
import { loadWireContext } from "../../scripts/wire/parse.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const ios = join(root, "mobile", "ios");
const transcript = join(ios, "Sikemux", "Chat", "Transcript");

const swiftAvailable =
  process.platform === "darwin" &&
  spawnSync("xcrun", ["--find", "swiftc"]).status === 0;

test(
  "keeps failed calls and sent messages inside a shut fold in the iOS transcript",
  { skip: !swiftAvailable },
  async () => {
    const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-failed-call-"));
    try {
      // The app's wire types are build output, so a checkout that has not built them writes its own.
      const wire = join(dir, "Wire.swift");
      writeFileSync(
        wire,
        (await emitPhoneAndGlanceSwift(await loadWireContext(root))).phone,
      );
      const binary = join(dir, "check");
      execFileSync(
        "xcrun",
        [
          "swiftc",
          "-parse-as-library",
          "-o",
          binary,
          wire,
          join(transcript, "RowFold.swift"),
          join(transcript, "ChatDetailFolding.swift"),
          join(ios, "Tests", "FailedCallFoldCheck", "main.swift"),
        ],
        { stdio: "pipe" },
      );
      const chats = ["login-fix", "signup-check"].map((name) =>
        join(root, `mobile/showcase/recorded/${name}.json`),
      );
      assert.equal(
        execFileSync(binary, chats, { encoding: "utf8" }).trim(),
        "ok",
      );
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);
