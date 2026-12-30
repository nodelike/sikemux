#!/usr/bin/env bash
# Credential-free, offline checks for platform release configuration and tooling.
set -euo pipefail

cd "$(dirname "$0")/.."
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

bash -n scripts/release-shape.sh scripts/build-mac.sh scripts/release.sh scripts/stamp-nightly.sh scripts/sign-helper.sh scripts/sign-mac.sh scripts/mac-entitlements.sh scripts/verify-release.sh scripts/publish-release.sh scripts/publish-windows.sh scripts/ship-release.sh scripts/ship-gate.sh scripts/sign-host.sh scripts/icons.sh scripts/check-release.sh scripts/check-rust.sh scripts/sentry-release.sh scripts/keep-linux-symbols.sh scripts/is-runner-shortage.sh scripts/inspect-ci-run.sh scripts/check-orchestrator-macos.sh scripts/dispatch-mac-release.sh scripts/probe-mac-runner.sh scripts/prune-rust-caches.sh scripts/report-binary-sizes.sh
bash -n packaging/arch/PKGBUILD packaging/arch/prepare.sh packaging/arch/build-release.sh packaging/homebrew/push-cask.sh
node --check scripts/verify-updater-signature.mjs
node --check scripts/app-metadata.mjs
node --check scripts/release-credits.mjs
node --check scripts/release-notes.mjs
node --check scripts/release-history.mjs
node --check scripts/build-core.mjs
node --check scripts/smoke-core.mjs
node --check scripts/build-voice-helper.mjs
node --check scripts/build-notch-helper.mjs
node --check scripts/build-sim-helper.mjs
node --check scripts/build-desktop-helper.mjs
python3 -c 'import plistlib, sys; plistlib.load(open(sys.argv[1], "rb"))' packaging/Info.plist
python3 -c 'import plistlib, sys; plistlib.load(open(sys.argv[1], "rb"))' packaging/icons/compiled/PartialInfo.plist
./scripts/icons.sh --check

if scripts/release.sh 0.2.0 fixture --nightly >/dev/null 2>&1; then
  echo "release tooling accepted a stable semver for the nightly channel" >&2
  exit 1
fi
if scripts/release.sh 0.2.0-beta.1 fixture >/dev/null 2>&1; then
  echo "release tooling accepted a prerelease semver for the stable channel" >&2
  exit 1
fi

node - <<'NODE'
const fs = require("node:fs");
const pkg = JSON.parse(fs.readFileSync("package.json", "utf8"));
const app = JSON.parse(require("node:child_process").execFileSync("node", ["scripts/app-metadata.mjs"], { encoding: "utf8" }));
const macBuild = fs.readFileSync("scripts/build-mac.sh", "utf8");
const linuxBuild = fs.readFileSync("scripts/build-linux.sh", "utf8");
const installer = fs.readFileSync("scripts/install.sh", "utf8");
const signHost = fs.readFileSync("scripts/sign-host.sh", "utf8");
const coreBuild = fs.readFileSync("scripts/build-core.mjs", "utf8");
const publish = fs.readFileSync("scripts/publish-release.sh", "utf8");
const releaseWorkflow = fs.readFileSync(".github/workflows/release.yml", "utf8");
const pkgbuild = fs.readFileSync("packaging/arch/PKGBUILD", "utf8");
const ciWorkflow = fs.readFileSync(".github/workflows/ci.yml", "utf8");
const hakari = fs.readFileSync(".config/hakari.toml", "utf8");
const moveFeed = fs.readFileSync("scripts/move-feed.sh", "utf8");
const soakWorkflow = fs.readFileSync(".github/workflows/nightly-soak.yml", "utf8");
const fail = (message) => { throw new Error(message); };

const backups = fs.readFileSync("server/deploy/backup-database", "utf8");
const promised = JSON.parse(fs.readFileSync("server/protocol/src/release.json", "utf8")).account.backupDays;
const prunedHours = Number(/^prune_older_than=(\d+)h$/m.exec(backups)?.[1]);
if (Math.ceil(prunedHours / 24) !== promised) fail(`backups are deleted after ${prunedHours}h, but the app promises ${promised} days`);

for (const gate of ["fmt", "hakari", "workspace-lints", "clippy", "no-plugins", "gpui-clippy", "gpui-test"]) {
  if (!ciWorkflow.includes(`run: scripts/check-rust.sh ${gate}\n`)) fail(`CI does not run the ${gate} gate pnpm check runs`);
}
if (pkg.workspaces) fail("root package.json must not declare workspaces linking server/");
for (const field of ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]) {
  for (const [name, spec] of Object.entries(pkg[field] ?? {})) {
    if (name.startsWith("@sikemux/") || /(?:^|[:/])server(?:\/|$)/.test(String(spec)) || String(spec).startsWith("workspace:")) {
      fail(`root package.json ${field}.${name} links into server/ (${spec}); keep server/ isolated`);
    }
  }
}
if (fs.existsSync("pnpm-workspace.yaml") && /\bserver\b/.test(fs.readFileSync("pnpm-workspace.yaml", "utf8"))) {
  fail("root pnpm-workspace.yaml must not link server/");
}
for (const half of ["core-unit-tests", "other-tests"]) {
  if (!ciWorkflow.includes(`run: scripts/check-rust.sh ${half}\n`)) fail(`CI does not run the ${half} half of the Rust tests`);
}
if (!ciWorkflow.includes("run: pnpm check:helpers\n")) fail("CI does not build the helpers pnpm check builds");
if (ciWorkflow.includes("secrets.RELEASE_ORCHESTRATOR_TOKEN")) {
  const probeStep = /\n      - name: Probe macOS check runner\n[\s\S]*?(?=\n      - |\n  [a-z0-9_-]+:|\n*$)/.exec(ciWorkflow)?.[0];
  const dispatchJob = /\n  macos-checks:\n[\s\S]*?(?=\n  [a-z0-9_-]+:|\n*$)/.exec(ciWorkflow)?.[0];
  if (!probeStep) fail("CI references secrets.RELEASE_ORCHESTRATOR_TOKEN without the Probe macOS check runner step");
  if (!dispatchJob) fail("CI references secrets.RELEASE_ORCHESTRATOR_TOKEN without the macos-checks job");
  const totalSecretRefs = ciWorkflow.split("secrets.RELEASE_ORCHESTRATOR_TOKEN").length - 1;
  const scopedSecretRefs =
    (probeStep.split("secrets.RELEASE_ORCHESTRATOR_TOKEN").length - 1) +
    (dispatchJob.split("secrets.RELEASE_ORCHESTRATOR_TOKEN").length - 1);
  if (totalSecretRefs !== scopedSecretRefs) {
    fail("CI references secrets.RELEASE_ORCHESTRATOR_TOKEN outside Probe macOS check runner and macos-checks");
  }
  const requiredGuards = [
    "inputs.skip_macos != true",
    "!inputs.ref",
    "github.repository == 'nodelike/sikemux'",
    "github.workflow_ref == 'nodelike/sikemux/.github/workflows/ci.yml@refs/heads/main'",
    "(github.event_name == 'push' || github.event_name == 'workflow_dispatch')",
    "github.ref == 'refs/heads/main'",
  ];
  for (const [label, block, indent] of [
    ["Probe macOS check runner", probeStep, "        "],
    ["macos-checks", dispatchJob, "    "],
  ]) {
    const ifClause = new RegExp(`\\n${indent}if:([\\s\\S]*?)(?=\\n${indent}[a-z_-]+:)`).exec(block)?.[1];
    if (!ifClause) fail(`CI ${label} is missing an if: guard`);
    for (const guard of requiredGuards) {
      if (!ifClause.includes(guard)) {
        fail(`CI ${label} if: guard must include ${guard}`);
      }
    }
  }
}
for (const crate of ["sikemux-app", "sikemux-gpui", ...fs.readdirSync("app/crates")]) {
  if (!hakari.includes(`"${crate}"`)) fail(`.config/hakari.toml lets workspace-hack traverse ${crate}, which would bring GPUI's dependencies into the core's builds`);
}
// The crates' `testing` features switch on test-only keys and shorter waits, so nothing that ships may enable one.
const manifests = ["crates", "plugins", "app/crates"].flatMap((dir) => fs.readdirSync(dir).map((name) => `${dir}/${name}/Cargo.toml`)).concat(["app/Cargo.toml", "app/lib/Cargo.toml"]).filter((path) => fs.existsSync(path));
for (const path of manifests) {
  let section = "";
  for (const line of fs.readFileSync(path, "utf8").split("\n")) {
    if (line.startsWith("[")) section = line;
    else if (/features\s*=\s*\[[^\]]*"testing"/.test(line) && !section.includes("dev-dependencies")) fail(`${path} turns on a testing feature outside its dev-dependencies, which would ship test-only behaviour`);
  }
}
if (!/^resolver = "2"$/m.test(fs.readFileSync("Cargo.toml", "utf8"))) fail("the workspace is not on resolver 2, so dev-dependencies' testing features would reach release builds");
for (const [name, text] of [["scripts/build-mac.sh", macBuild], ["scripts/build-linux.sh", linuxBuild], ["scripts/build-core.mjs", coreBuild], [".github/workflows/release.yml", releaseWorkflow]]) {
  if (text.includes("--all-features")) fail(`${name} builds with --all-features, which would ship the crates' testing features`);
}
if (pkg.version !== app.version) fail("package.json and the GPUI app's versions differ");
if (app.name !== "Sikemux" || app.identifier !== "com.nodelike.sikemux") fail("the app's name or identifier changed");
if (app["dev-name"] !== "Sikemux Dev" || app["dev-identifier"] !== "com.nodelike.sikemux.dev") fail("the dev app's name or identifier changed");
if (!macBuild.includes("cargo build --release --locked --bin sikemux")) fail("macOS build does not build the GPUI app");
if (!macBuild.includes('/usr/bin/hdiutil convert "$LAYOUT.rw.dmg" -format ULMO')) fail("macOS build does not pack the DMG");
if (!macBuild.includes('"$ROOT/packaging/dmg/DS_Store" "$LAYOUT/.DS_Store"')) fail("macOS build does not copy packaging/dmg/DS_Store into the DMG");
if (!fs.existsSync("packaging/dmg/DS_Store")) fail("packaging/dmg/DS_Store is missing");
const macSign = fs.readFileSync("scripts/sign-mac.sh", "utf8");
if (!macSign.includes('"$MOUNT/.DS_Store" "$ROOT/packaging/dmg/DS_Store"')) fail("macOS signing does not verify the DMG's .DS_Store layout");
if (!macSign.includes('pack_updater_zst_archive "$APP" "$TAR_ZST"')) fail("macOS signing does not pack Sikemux.app.tar.zst");
if (!macSign.includes('"$TAURI_CLI" signer sign --app-version "$VERSION" "$TAR_ZST"')) fail("macOS signing does not sign Sikemux.app.tar.zst");
const releaseShape = fs.readFileSync("scripts/release-shape.sh", "utf8");
if (!releaseShape.includes('/usr/bin/stat -f%z "$path"')) fail("scripts/release-shape.sh does not pin /usr/bin/stat on macOS");
const verifyRelease = fs.readFileSync("scripts/verify-release.sh", "utf8");
if (!verifyRelease.includes('node "$ROOT/scripts/verify-updater-signature.mjs" "$TAR_ZST" "$SIG_ZST" "$VERSION"')) {
  fail("scripts/verify-release.sh does not verify the zstd updater signature");
}
if (!verifyRelease.includes('"zst": {')) fail("scripts/verify-release.sh does not emit additive zst entry in latest.json");
if (!publish.includes('"$TAR_ZST" "$SIG_ZST"')) fail("releases do not publish Sikemux.app.tar.zst and its signature");
if (!releaseWorkflow.includes("brew install zstd") || !releaseWorkflow.includes("target/release/bundle/macos/*.app.tar.zst")) {
  fail("the Release workflow does not install zstd or upload Sikemux.app.tar.zst");
}
for (const snippet of [
  "cdhash H\"",
  'certificate leaf[subject.OU] = $expected_team',
  'check_designated_requirement "$ARCHIVE_APP" "$APP_IDENTIFIER" "$APP_TEAM"',
  'check_designated_requirement "$CORE_APP" "$APP_IDENTIFIER.core" "$APP_TEAM"',
  'check_designated_requirement "$NOTCH_APP" "$APP_IDENTIFIER.notch" "$APP_TEAM"',
  'check_designated_requirement "$helper" "$APP_IDENTIFIER.${base#sikemux-}" "$APP_TEAM"',
]) {
  if (!verifyRelease.includes(snippet)) {
    fail(`scripts/verify-release.sh lost macOS designated-requirement TCC guard: ${snippet}`);
  }
}
const signHelper = fs.readFileSync("scripts/sign-helper.sh", "utf8");
if (!signHelper.includes('--identifier "$identifier" --options runtime')) {
  fail("scripts/sign-helper.sh no longer signs helpers with an explicit identifier and hardened runtime");
}
if (!macBuild.includes("_aarch64.dmg")) fail("the DMG's name lost the _aarch64.dmg suffix sikemux.com finds its Download button by");
if (!macBuild.includes('"$ROOT/packaging/icons/build/Assets.car" "$APP_PATH/Contents/Resources/Assets.car"')) fail("Assets.car is not bundled");
if (!macBuild.includes('-c "Merge $ROOT/packaging/Info.plist"')) fail("pre-signing Info.plist merge is not configured");
if (app["minimum-macos"] !== "11.0") fail("unexpected minimum macOS version");
if (!app.description) fail("the app has no description for its Linux packages");
if (!macBuild.includes('--entitlements "$ROOT/packaging/Entitlements.plist"')) fail("microphone entitlement is not configured");
if (pkg.scripts?.["build:linux"] !== "scripts/build-linux.sh") fail("pnpm build:linux does not run scripts/build-linux.sh");
if (!linuxBuild.includes("node scripts/build-core.mjs")) fail("Linux build does not build the core");
if (!linuxBuild.includes("cargo build --release --locked --bin sikemux")) fail("Linux build does not build the GPUI app");
for (const name of ["Sikemux_${VERSION}_${DEB_ARCH}.deb", "Sikemux_${VERSION}_${DEB_ARCH}.AppImage"]) {
  if (!linuxBuild.includes(name)) fail(`Linux build does not make ${name}`);
  if (!installer.includes(name)) fail(`the installer does not download ${name}`);
}
if (!linuxBuild.includes("sha256sum -c")) fail("Linux build runs packaging tools it has not checked");
if (!/aarch64\)[^;]*LINUXDEPLOY_SHA256=[^;]*;;/.test(linuxBuild)) fail("Linux build does not make the arm64 AppImage");
for (const [name, script] of [["sign-host.sh", signHost], ["publish-release.sh", publish]]) {
  if (!script.includes("[[ ${#APPIMAGES[@]} -eq 2 ]]")) fail(`${name} does not take both the amd64 and arm64 AppImages`);
}
if (!linuxBuild.includes('"$BUNDLE/tar/Sikemux_${VERSION}_${DEB_ARCH}.tar.gz"')) fail("Linux build does not make the tarball the Arch package is made from");
if (!pkgbuild.includes("/Sikemux_${_version}_amd64.tar.gz")) fail("the PKGBUILD does not download the tarball the Linux build makes");
if (!installer.includes("pacman -U --noconfirm") || !installer.includes("-1-x86_64.pkg.tar.zst")) fail("the installer does not install the Arch package with pacman");
if (!releaseWorkflow.includes("packaging/arch/build-release.sh")) fail("the Release workflow does not build and install the Arch package");
if (!publish.includes('"${SYMBOLS[@]}" "${TARBALLS[@]}" "${TARBALL_SIGS[@]}" "$PACMAN_PACKAGE" "${PACMAN_REPOSITORY[@]}")')) fail("releases do not publish the Linux tarball, its signature, the Arch package and its repository");
if (!installer.includes("[sikemux]") || !installer.includes("Server = %s/releases/latest/download")) fail("the installer does not point pacman at the latest stable release");
if (/TAURI_SIGNING|signer sign/.test(linuxBuild)) fail("Linux builds must not require updater credentials");
if (!releaseWorkflow.includes("run: pnpm build:linux")) fail("the Release workflow does not build the Linux packages");
if (!publish.includes('"${DEBS[@]}" "${APPIMAGES[@]}"')) fail("releases do not publish the Linux packages");
if (!releaseWorkflow.includes("scripts/package-host.sh")) fail("the Release workflow does not build the Linux host core");
if (!releaseWorkflow.includes("scripts/package-browserd.sh")) fail("the Release workflow does not build the Linux headless browser companion");
if (!publish.includes('RELEASE_CMD+=("${BROWSERD[@]}" "${BROWSERD_SHA[@]}")')) fail("releases do not publish the Linux headless browser companion and its sha256");
if (!installer.includes("--browser")) fail("the installer does not offer --browser for the Linux headless browser companion");
if (!publish.includes('"${APPIMAGES[@]}" "${HOSTS[@]}" "${HOST_SIGS[@]}"')) fail("releases do not publish the Linux host core and its signatures");
if (!publish.includes('"${HOST_SIGS[@]}" "$INSTALLER"')) fail("releases do not publish the installer made for their files");
if (!releaseWorkflow.includes("scripts/sign-host.sh")) fail("the Release workflow does not sign the Linux host core");
if (!releaseWorkflow.includes('./scripts/sign-packages.sh "${{ needs.plan.outputs.version }}" target/release/bundle')) fail("the Release workflow does not sign the apt indexes");
if (!publish.includes('"$PACKAGES_INDEX" "$DMG"')) fail("releases do not carry the signed package indexes their suites copy");
const ship = fs.readFileSync("scripts/ship-release.sh", "utf8");
if (!ship.includes("gh workflow run packages.yml -f suite=stable") || !ship.includes("gh workflow run packages.yml -f suite=nightly")) fail("shipping a stable release does not move both package suites");
if (!publish.includes('"${RELEASE_CMD[@]}" "$MANIFEST" --prerelease\n  scripts/move-feed.sh staff "$VERSION"')) fail("a stable build does not publish as a candidate only the staff feed serves");
if (!publish.includes('RELEASE_CMD+=("$ROOT/RELEASE_CHANGES.md")')) fail("releases do not attach RELEASE_CHANGES.md to both stable and nightly builds");
if (!releaseWorkflow.includes("<!-- sikemux-release-manifest")) fail("the Release workflow does not verify the bundled release manifest in RELEASE_CHANGES.md");
const shipWorkflow = fs.readFileSync(".github/workflows/ship.yml", "utf8");
if (!/ship:[\s\S]*?needs: \[find, gate\]\n\s*if: needs\.gate\.outputs\.ready == 'true'/.test(shipWorkflow)) fail("Ship publishes without its gate passing");
if (!moveFeed.includes("gh workflow run packages.yml -f suite=nightly")) fail("moving the nightly feed does not move the nightly package suite");
if (!/promote:[\s\S]*?actions: write/.test(soakWorkflow)) fail("the soak's promote job cannot start the package suite move");
if (!signHost.includes('"${HOSTS[@]}" "${APPIMAGES[@]}" "${TARBALLS[@]}"')) fail("releases do not sign the AppImages and Linux tarballs with the updater key");
if (!publish.includes('"$INSTALLER" "${APPIMAGE_SIGS[@]}"')) fail("releases do not publish the AppImage's update signature");
if (!publish.includes('"${APPIMAGE_SIGS[@]}" "${SYMBOLS[@]}"')) fail("releases do not publish the Mac dSYMs that name a crash's frames");
if (!releaseWorkflow.includes('run: scripts/sentry-release.sh "$VERSION" target/symbols')) fail("the Release workflow does not send Sentry the symbols that name a crash's frames");
if ((releaseWorkflow.match(/scripts\/keep-linux-symbols\.sh/g) ?? []).length !== 4) fail("the Release workflow does not keep the symbols of each Linux binary it builds");
if (!publish.includes('manifest["platforms"][f"linux-{arch}"]')) fail("the update feed does not offer the AppImages");
if (!publish.includes('manifest["platforms"][f"linux-tar-{arch}"]')) fail("the update feed does not offer the Linux tarballs");
if (!publish.includes('manifest["platforms"][f"host-linux-{arch}"]')) fail("the update feed does not offer the host cores");
if (!releaseWorkflow.includes("scripts/smoke-host-install.sh")) fail("the Release workflow does not install the host core with its own installer");
const helpers = fs.readFileSync("scripts/release-shape.sh", "utf8").match(/^PUBLISHED_HELPERS=\((.*)\)$/m)?.[1].split(" ") ?? [];
if (helpers.join(" ") !== "sikemux-voice sikemux-sim sikemux-desktop") fail("a release no longer publishes the voice, simulator and desktop helpers the app downloads");
for (const helper of helpers) {
  if (!fs.existsSync(`scripts/build-${helper.replace("sikemux-", "")}-helper.mjs`)) fail(`no build script for ${helper}`);
}
if (!macBuild.includes('build-${helper#sikemux-}-helper.mjs')) fail("macOS build does not build the published helpers");
if (!macBuild.includes("build-notch-helper.mjs")) fail("macOS build does not build the notch helper");
if (!macBuild.includes('"$ROOT/packaging/binaries/notch/Sikemux Notch.app" "$APP_PATH/Contents/Helpers/Sikemux Notch.app"')) fail("the macOS bundle must carry the notch helper app");
if (!publish.includes('"$SIG" "${HELPERS[@]}" "${DEBS[@]}"')) fail("releases do not publish the helpers the app downloads");
if (!linuxBuild.includes('"$PI_TOOLS" "$PACKAGE/usr/lib/sikemux/sikemux_pi_tools.ts"')) fail("Linux packages do not carry the Pi browser extension");
if (!macBuild.includes("build-core.mjs")) fail("macOS build does not build the core");
if (!macBuild.includes('"$ROOT/packaging/binaries/core/Helpers/Sikemux Core.app" "$APP_PATH/Contents/Helpers/Sikemux Core.app"')) fail("the macOS bundle must carry the core app");
if (app["core-link"] !== "../Helpers/Sikemux Core.app/Contents/MacOS/sikemux-host" || !macBuild.includes('ln -s "$CORE_LINK_TARGET" "$APP_PATH/Contents/MacOS/sikemux-host"')) fail("the macOS bundle must link Contents/MacOS/sikemux-host to the core");
for (const profile of ["sikemux-developer-id", "sikemux-core-developer-id"]) {
  if (!fs.existsSync(`packaging/macos/${profile}.provisionprofile`)) fail(`packaging/macos/${profile}.provisionprofile is missing`);
}
if (!coreBuild.includes("smokeCore")) fail("the core build does not run its smoke test");
for (const [name, text] of [["scripts/build-mac.sh", macBuild], ["scripts/build-core.mjs", coreBuild], [".github/workflows/release.yml", releaseWorkflow]]) {
    if (/--all-features|--features[ =][^\n]*\bdrive\b/.test(text)) fail(`${name} turns on a test kit's feature`);
}
if (!macBuild.includes("window driver could not listen")) {
    fail("macOS build no longer refuses a binary built with a test kit's feature");
}
const updates = fs.readFileSync("crates/sikemux-corekit/src/release_feed.rs", "utf8");
if (!updates.includes('"https://github.com/nodelike/sikemux/releases/latest/download/latest.json"')) {
  fail("the stable update feed is not the expected HTTPS latest.json URL");
}
if (!updates.includes('include_str!("../../../app/Cargo.toml")')) fail("the core does not take the updater key from the GPUI app's Cargo.toml");
const publicKeyText = Buffer.from(app["updater-key"], "base64").toString("utf8").trim();
const publicLines = publicKeyText.split("\n");
if (publicLines.length !== 2 || !publicLines[0].startsWith("untrusted comment:")) fail("invalid updater public-key envelope");
const packet = Buffer.from(publicLines[1], "base64");
if (packet.length !== 42 || packet.subarray(0, 2).toString("ascii") !== "Ed") fail("invalid updater Ed25519 public key");

const winIco = fs.readFileSync("brand/windows/sikemux.ico");
if (winIco.length < 6 || winIco.readUInt16LE(0) !== 0 || winIco.readUInt16LE(2) !== 1) fail("brand/windows/sikemux.ico has an invalid ICO header");
const winIcoCount = winIco.readUInt16LE(4);
const requiredWinSizes = [16, 24, 32, 48, 64, 128, 256];
const foundWinSizes = new Set();
for (let i = 0; i < winIcoCount; i++) {
  const off = 6 + i * 16;
  const w = winIco[off] || 256;
  const h = winIco[off + 1] || 256;
  const bpp = winIco.readUInt16LE(off + 6);
  const size = winIco.readUInt32LE(off + 8);
  const dataOff = winIco.readUInt32LE(off + 12);
  if (w !== h || bpp !== 32 || dataOff + size > winIco.length) fail(`brand/windows/sikemux.ico has invalid entry ${i}`);
  const frame = winIco.subarray(dataOff, dataOff + size);
  if (w === 256) {
    const pngSig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
    if (!frame.subarray(0, 8).equals(pngSig) || frame.readUInt32BE(16) !== 256 || frame.readUInt32BE(20) !== 256) {
      fail("brand/windows/sikemux.ico 256x256 frame is not a valid 256x256 PNG");
    }
  } else {
    const andStride = ((w + 31) >> 5) * 4;
    const expected = 40 + w * w * 4 + andStride * w;
    if (
      frame.readUInt32LE(0) !== 40 ||
      frame.readInt32LE(4) !== w ||
      frame.readInt32LE(8) !== w * 2 ||
      frame.readUInt16LE(12) !== 1 ||
      frame.readUInt16LE(14) !== 32 ||
      frame.readUInt32LE(16) !== 0 ||
      frame.length !== expected
    ) {
      fail(`brand/windows/sikemux.ico ${w}x${w} frame has an invalid DIB header or size`);
    }
    let hasAlpha = false;
    for (let p = 3; p < w * w * 4; p += 4) {
      if (frame[40 + p] !== 0) { hasAlpha = true; break; }
    }
    if (!hasAlpha) fail(`brand/windows/sikemux.ico ${w}x${w} frame is completely transparent`);
    let hasMask = false;
    for (let m = 40 + w * w * 4; m < expected; m++) {
      if (frame[m] !== 0) { hasMask = true; break; }
    }
    if (!hasMask) fail(`brand/windows/sikemux.ico ${w}x${w} frame has an empty AND mask`);
  }
  foundWinSizes.add(w);
}
for (const size of requiredWinSizes) {
  if (!foundWinSizes.has(size)) fail(`brand/windows/sikemux.ico is missing the ${size}x${size} frame`);
}
const iss = fs.readFileSync("packaging/windows/sikemux.iss", "utf8");
if (!iss.includes("SetupIconFile=sikemux.ico") || !iss.includes("UninstallDisplayIcon={app}\\{#Exe},0") || !iss.includes('IconFilename: "{app}\\{#Exe}"; IconIndex: 0')) {
  fail("packaging/windows/sikemux.iss lost its installer, uninstall or Start Menu icon wiring");
}
if (!iss.includes("WizardImageFile=wizard-banner.bmp") || !iss.includes("WizardSmallImageFile=wizard-small.bmp")) {
  fail("packaging/windows/sikemux.iss lost its branded wizard images");
}
if (!iss.includes("CreateOutputMsgPage(wpSelectDir,")) {
  fail("packaging/windows/sikemux.iss Privacy page must immediately precede the tasks page (after wpSelectDir)");
}
for (const [bmpPath, expW, expH] of [["brand/windows/wizard-small.bmp", 110, 110], ["brand/windows/wizard-banner.bmp", 328, 628]]) {
  const bmp = fs.readFileSync(bmpPath);
  if (bmp.length < 54 || bmp.subarray(0, 2).toString("ascii") !== "BM" || bmp.readInt32LE(18) !== expW || bmp.readInt32LE(22) !== expH || bmp.readUInt16LE(28) !== 24) {
    fail(`${bmpPath} is not a valid ${expW}x${expH} 24-bit BMP`);
  }
}
const cargoConfig = fs.readFileSync(".cargo/config.toml", "utf8");
for (const target of ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"]) {
  const re = new RegExp(`\\[target\\.${target}\\][\\s\\S]*?target-feature=\\+crt-static`);
  if (!re.test(cargoConfig)) fail(`.cargo/config.toml does not enable +crt-static for ${target}`);
}
for (const buildRs of ["app/build.rs", "crates/sikemux-host/build.rs"]) {
  if (!fs.readFileSync(buildRs, "utf8").includes("brand/windows/sikemux.ico")) {
    fail(`${buildRs} no longer embeds brand/windows/sikemux.ico`);
  }
}
const winReleaseWorkflow = fs.readFileSync(".github/workflows/windows-release.yml", "utf8");
if (!winReleaseWorkflow.includes("packaging\\windows\\check-icon.ps1")) fail("Windows download workflow no longer checks embedded binary icons");
if (!winReleaseWorkflow.includes("packaging\\windows\\check-runtime.ps1")) fail("Windows download workflow no longer checks static CRT linkage");
for (const secret of ["BITBUCKET_OAUTH_SECRET", "KLIPY_API_KEY"]) {
  if (!winReleaseWorkflow.includes(`secrets.${secret}`)) fail(`Windows download workflow does not pass ${secret}`);
}
if (!fs.readFileSync("packaging/windows/build.ps1", "utf8").includes("check-icon.ps1")) fail("Windows installer build no longer checks the setup exe icon");
if (!fs.readFileSync("packaging/windows/build.ps1", "utf8").includes("check-runtime.ps1")) fail("Windows installer build no longer checks static CRT linkage");
if (!fs.readFileSync("packaging/windows/prove.ps1", "utf8").includes("check-icon.ps1")) fail("Windows installer proof no longer checks installed icons");
if (!fs.readFileSync("packaging/windows/prove.ps1", "utf8").includes("check-runtime.ps1")) fail("Windows installer proof no longer checks static CRT linkage");
NODE

# Shipped clients resolve this exact URL, so the endpoint is a fixed contract.
grep -Fq 'releases/download/nightly/latest.json' crates/sikemux-corekit/src/release_feed.rs || {
  echo "nightly updater endpoint is missing" >&2
  exit 1
}
# shellcheck disable=SC2016
grep -Fq 'gh release upload "$FEED" "$MANIFEST" --clobber' scripts/move-feed.sh || {
  echo "the update feeds no longer repoint their latest.json" >&2
  exit 1
}
# shellcheck disable=SC2016
grep -Fq 'RELEASE_CMD=(gh release create "v$VERSION"' scripts/publish-release.sh || {
  echo "nightly channel does not publish an immutable versioned release" >&2
  exit 1
}
# shellcheck disable=SC2016
if grep -E 'gh release (create|upload|edit) ("\$FEED"|nightly|staff)' scripts/publish-release.sh scripts/move-feed.sh | grep -qE '\$(DMG|TAR|SIG)'; then
  echo "an update feed attaches builds to its moving pointer release" >&2
  exit 1
fi
# shellcheck disable=SC2016
grep -Fq 'MANIFEST="$BUNDLE/latest.json"' scripts/verify-release.sh || {
  echo "nightly manifest is not written beside its artifacts" >&2
  exit 1
}
grep -Fq 'pathlib.Path("latest.json").write_text' scripts/verify-release.sh && {
  echo "release tooling still hardcodes the repo-root manifest path" >&2
  exit 1
}
grep -Fq 'stable releases must be cut from a release/<line> branch' scripts/release.sh || {
  echo "stable releases are not pinned to a release branch" >&2
  exit 1
}
grep -Fq 'nightly releases must be cut from main' scripts/release.sh || {
  echo "nightly releases are not pinned to main" >&2
  exit 1
}
# shellcheck disable=SC2016
grep -Fq '[[ "${GITHUB_ACTIONS:-}" == "true" ]] || fail "releases publish from the Release workflow' scripts/release.sh || {
  echo "release tooling can publish from outside the Release workflow" >&2
  exit 1
}
# shellcheck disable=SC2016
grep -Fq './scripts/release.sh "$VERSION" "$(cat RELEASE_NOTES.md)" "${flags[@]}"' .github/workflows/release.yml || {
  echo "the Release workflow no longer builds through scripts/release.sh" >&2
  exit 1
}
# shellcheck disable=SC2016
grep -Fq './scripts/publish-release.sh "$VERSION" "$(cat RELEASE_NOTES.md)"' .github/workflows/release.yml || {
  echo "the Release workflow no longer publishes through scripts/publish-release.sh" >&2
  exit 1
}
grep -Fq 'group: release' .github/workflows/release.yml || {
  echo "the Release workflow allows concurrent releases" >&2
  exit 1
}

if ! grep -Fxq "OLDEST_GLIBC=2.34" scripts/install.sh || ! grep -Fq "container: almalinux:9" .github/workflows/release.yml; then
  echo "the host core is built on AlmaLinux 9 for glibc 2.34; change the installer's OLDEST_GLIBC and build-host's container together" >&2
  exit 1
fi

if ! grep -Fxq "OLDEST_APP_GLIBC=2.35" scripts/install.sh || ! grep -Fq "container: ubuntu:22.04" .github/workflows/release.yml; then
  echo "the Linux packages are built on Ubuntu 22.04 for glibc 2.35; change the installer's OLDEST_APP_GLIBC and the packages' container together" >&2
  exit 1
fi

CARGO_METADATA="$(cargo metadata --offline --locked --no-deps --format-version 1)"
PACKAGE_VERSION="$(node -p "require('./package.json').version")"
CARGO_VERSION="$(node -e '
  const metadata = JSON.parse(require("fs").readFileSync(0, "utf8"));
  const host = metadata.packages.find((pkg) => pkg.name === "sikemux-host");
  if (!host) process.exit(1);
  process.stdout.write(host.version);
' <<<"$CARGO_METADATA")"
[[ "$PACKAGE_VERSION" == "$CARGO_VERSION" ]] || {
  echo "package.json and Cargo package versions differ" >&2
  exit 1
}

# 0.6.4-nightly.239 was published with an empty list of changes.
NOTES_REPO="$TMP/notes-repo"
mkdir -p "$NOTES_REPO/crates/sikemux-repo/src/server"
git -C "$NOTES_REPO" init --quiet
git -C "$NOTES_REPO" -c user.name=check -c user.email=check@localhost commit --quiet --allow-empty -m "base"
printf '// fixture\n' >"$NOTES_REPO/crates/sikemux-repo/src/server/who_wrote.rs"
git -C "$NOTES_REPO" add crates/sikemux-repo/src/server/who_wrote.rs
git -C "$NOTES_REPO" -c user.name=check -c user.email=check@localhost commit --quiet -m "who_wrote: a file's path in a checkout uses slashes on Windows"
if [[ -z "$(cd "$NOTES_REPO" && node "$OLDPWD/scripts/release-notes.mjs" app HEAD~1 HEAD)" ]]; then
  echo "0.6.4-nightly.239's notes list nothing" >&2
  exit 1
fi

# Verify internal PR review/audit subjects are filtered while real user-facing notes and
# multi-release bundled manifests are generated cleanly across stable boundaries.
HISTORY_REPO="$TMP/history-repo"
mkdir -p "$HISTORY_REPO/app/src"
git -C "$HISTORY_REPO" init --quiet
git -C "$HISTORY_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet --allow-empty -m "init"
git -C "$HISTORY_REPO" tag v0.1.0
printf 'a\n' >"$HISTORY_REPO/app/src/a.rs"
git -C "$HISTORY_REPO" add app/src/a.rs
git -C "$HISTORY_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet -m "chat: keep scroll position when new messages arrive"
git -C "$HISTORY_REPO" tag v0.2.0-nightly.1
printf 'b\n' >"$HISTORY_REPO/app/src/a.rs"
git -C "$HISTORY_REPO" add app/src/a.rs
git -C "$HISTORY_REPO" -c user.name="Bob" -c user.email="bob@example.com" commit --quiet -m "Accounts: address PR #743 review findings"
printf 'c\n' >"$HISTORY_REPO/app/src/a.rs"
git -C "$HISTORY_REPO" add app/src/a.rs
git -C "$HISTORY_REPO" -c user.name="Bob" -c user.email="bob@example.com" commit --quiet -m "Permissions: address PR #738 audit findings"
git -C "$HISTORY_REPO" tag v0.2.0
printf 'd\n' >"$HISTORY_REPO/app/src/a.rs"
git -C "$HISTORY_REPO" add app/src/a.rs
git -C "$HISTORY_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet -m "macos: add terminal button beside the Desk toggle"
(cd "$HISTORY_REPO" && node "$OLDPWD/scripts/release-history.mjs" 0.3.0-nightly.1 HEAD --nightly --offline >"$TMP/history.md")
node - "$TMP/history.md" <<'NODE'
const fs = require("node:fs");
const text = fs.readFileSync(process.argv[2], "utf8");
if (text.includes("PR #743") || text.includes("PR #738")) {
  throw new Error("release-notes.mjs leaked internal PR review/audit subjects");
}
if (!text.includes("macOS: add terminal button beside the Desk toggle")) {
  throw new Error("release-notes.mjs did not preserve brand casing for macOS");
}
const match = text.match(/<!-- sikemux-release-manifest\n([\s\S]*?)\n-->/);
if (!match) throw new Error("release-history.mjs omitted embedded manifest");
const manifest = JSON.parse(match[1]);
if (manifest.base !== "v0.1.0" || manifest.target !== "v0.3.0-nightly.1") {
  throw new Error(`unexpected manifest bounds: ${manifest.base}..${manifest.target}`);
}
const total = manifest.releases.reduce((sum, r) => sum + r.commits, 0);
if (total !== 4) throw new Error(`expected 4 commits across fixture releases, got ${total}`);
if (!manifest.releases.some((r) => r.tag === "v0.2.0" && r.stable === true)) {
  throw new Error("manifest did not preserve intermediate stable release v0.2.0");
}
NODE

# Verify CLI entrypoints still execute when invoked through symlinks.
ln -s "$PWD/scripts/release-notes.mjs" "$TMP/release-notes-link.mjs"
ln -s "$PWD/scripts/release-history.mjs" "$TMP/release-history-link.mjs"
if [[ -z "$(cd "$HISTORY_REPO" && node "$TMP/release-notes-link.mjs" app v0.2.0 HEAD --nightly)" ]]; then
  echo "symlinked release-notes.mjs exited without producing notes" >&2
  exit 1
fi
if [[ -z "$(cd "$HISTORY_REPO" && node "$TMP/release-history-link.mjs" 0.3.0-nightly.1 HEAD --nightly --offline)" ]]; then
  echo "symlinked release-history.mjs exited without producing history" >&2
  exit 1
fi

# Verify stamp-nightly.sh never writes a self-diff when v$VERSION already exists on HEAD
# (the Windows nightly case dispatched after publish-release.sh tags HEAD) and handles
# having no prior nightly tag cleanly under set -euo pipefail.
STAMP_REPO="$TMP/stamp-repo"
mkdir -p "$STAMP_REPO/scripts" "$STAMP_REPO/app/src"
cp scripts/stamp-nightly.sh scripts/release-notes.mjs scripts/release-history.mjs "$STAMP_REPO/scripts/"
printf '#!/usr/bin/env bash\nexit 0\n' >"$STAMP_REPO/scripts/set-version.sh"
chmod +x "$STAMP_REPO/scripts/stamp-nightly.sh" "$STAMP_REPO/scripts/set-version.sh"
git -C "$STAMP_REPO" init --quiet
git -C "$STAMP_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet --allow-empty -m "init"
git -C "$STAMP_REPO" tag v0.6.10
printf 'first\n' >"$STAMP_REPO/app/src/a.rs"
git -C "$STAMP_REPO" add app/src/a.rs
git -C "$STAMP_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet -m "chat: first nightly change"
git -C "$STAMP_REPO" tag v0.6.11-nightly.1
SIKEMUX_RELEASE_HISTORY_OFFLINE=1 "$STAMP_REPO/scripts/stamp-nightly.sh" 0.6.11-nightly.1 >/dev/null
if grep -Fq "v0.6.11-nightly.1...v0.6.11-nightly.1" "$STAMP_REPO/RELEASE_NOTES.md"; then
  echo "stamp-nightly.sh wrote a self-diff when no prior nightly existed" >&2
  exit 1
fi
printf 'second\n' >"$STAMP_REPO/app/src/a.rs"
git -C "$STAMP_REPO" add app/src/a.rs
git -C "$STAMP_REPO" -c user.name="Alice" -c user.email="alice@example.com" commit --quiet -m "chat: second nightly change"
git -C "$STAMP_REPO" tag v0.6.11-nightly.2
SIKEMUX_RELEASE_HISTORY_OFFLINE=1 "$STAMP_REPO/scripts/stamp-nightly.sh" 0.6.11-nightly.2 >/dev/null
if ! grep -Fq "## New since 0.6.11-nightly.1" "$STAMP_REPO/RELEASE_NOTES.md" \
  || ! grep -Fq "Chat: second nightly change" "$STAMP_REPO/RELEASE_NOTES.md" \
  || ! grep -Fq "v0.6.11-nightly.1...v0.6.11-nightly.2" "$STAMP_REPO/RELEASE_NOTES.md" \
  || grep -Fq "v0.6.11-nightly.2...v0.6.11-nightly.2" "$STAMP_REPO/RELEASE_NOTES.md"; then
  echo "stamp-nightly.sh wrote a self-diff or wrong range when v\$VERSION already existed on HEAD" >&2
  cat "$STAMP_REPO/RELEASE_NOTES.md" >&2
  exit 1
fi

# Exercise the verifier against a fresh ephemeral key and prove that changing
# the signed bytes, or signing with another key, is rejected. The fixture signs
# as minisign does for the updater: Ed25519 over the file's BLAKE2b-512, then
# over that signature and its trusted comment. No project key or network is used.
printf 'offline updater verifier fixture\n' >"$TMP/artifact.tar.gz"
node - "$TMP" <<'NODE'
const crypto = require("node:crypto");
const fs = require("node:fs");
const dir = process.argv[2];
const artifact = fs.readFileSync(`${dir}/artifact.tar.gz`);
const minisign = (name) => {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const id = crypto.randomBytes(8);
  const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
  const signature = crypto.sign(null, crypto.createHash("blake2b512").update(artifact).digest(), privateKey);
  const trusted = "timestamp:0\tfile:artifact.tar.gz\tversion:1.0.0";
  const global = crypto.sign(null, Buffer.concat([signature, Buffer.from(trusted)]), privateKey);
  const pub = `untrusted comment: minisign public key\n${Buffer.concat([Buffer.from("Ed"), id, raw]).toString("base64")}\n`;
  const sig = `untrusted comment: signature\n${Buffer.concat([Buffer.from("ED"), id, signature]).toString("base64")}\ntrusted comment: ${trusted}\n${global.toString("base64")}\n`;
  fs.writeFileSync(`${dir}/${name}.pub`, Buffer.from(pub).toString("base64"));
  fs.writeFileSync(`${dir}/${name}.sig`, Buffer.from(sig).toString("base64"));
};
minisign("test");
minisign("other");
NODE
node scripts/verify-updater-signature.mjs "$TMP/artifact.tar.gz" "$TMP/test.sig" 1.0.0 "$(cat "$TMP/test.pub")" >/dev/null
if node scripts/verify-updater-signature.mjs "$TMP/artifact.tar.gz" "$TMP/other.sig" 1.0.0 "$(cat "$TMP/test.pub")" >"$TMP/other.out" 2>&1; then
  echo "updater verifier accepted an artifact signed with another key" >&2
  exit 1
fi
if node scripts/verify-updater-signature.mjs "$TMP/artifact.tar.gz" "$TMP/test.sig" 1.0.1 "$(cat "$TMP/test.pub")" >"$TMP/version.out" 2>&1; then
  echo "updater verifier accepted a signature made for another version" >&2
  exit 1
fi
printf 'tampered\n' >>"$TMP/artifact.tar.gz"
if node scripts/verify-updater-signature.mjs "$TMP/artifact.tar.gz" "$TMP/test.sig" 1.0.0 "$(cat "$TMP/test.pub")" >"$TMP/tamper.out" 2>&1; then
  echo "updater verifier accepted a modified artifact" >&2
  exit 1
fi

# Verify scripts/report-binary-sizes.sh strictly exits 0 on edge cases (trailing flag,
# null sha, boolean baseline values, dash-prefixed path, unwritable baseline output).
printf 'fixture-binary-bytes\n' >"$TMP/-dash-bin"
cat >"$TMP/weird-baseline.json" <<'JSON'
{"schema_version":1,"sha":null,"binaries":{"dash":{"raw_bytes":true,"gz_bytes":false}}}
JSON
./scripts/report-binary-sizes.sh \
  --baseline "$TMP/weird-baseline.json" \
  --write-baseline "/dev/null/impossible/baseline.json" \
  "dash=$TMP/-dash-bin" \
  --sha >/dev/null 2>&1

echo "✓ Release tooling static checks passed"
