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

function runIosMultiServerCheck() {
  const dir = mkdtempSync(join(tmpdir(), "sikemux-ios-multiserver-"));
  try {
    const binary = join(dir, "check");
    execFileSync(
      "xcrun",
      [
        "swiftc",
        "-parse-as-library",
        "-o",
        binary,
        join(ios, "Sikemux", "Core", "ServerId.swift"),
        join(ios, "Sikemux", "Core", "DeepLinkValidation.swift"),
        join(ios, "Sikemux", "Core", "AuthConfig.swift"),
        join(ios, "Sikemux", "Core", "AuthConfigDiscovery.swift"),
        join(ios, "Sikemux", "Account", "AccountTokenError.swift"),
        join(ios, "Sikemux", "Account", "OidcPkce.swift"),
        join(ios, "Sikemux", "App", "Route.swift"),
        join(ios, "Tests", "MultiServerCheck", "main.swift"),
      ],
      { stdio: "pipe" },
    );
    return execFileSync(binary, [], { encoding: "utf8" }).trim();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test(
  "verifies iOS ServerId, invite URIs, AuthConfig decoding, and OIDC PKCE",
  { skip: !swiftAvailable },
  () => {
    assert.equal(runIosMultiServerCheck(), "ok");
  },
);
