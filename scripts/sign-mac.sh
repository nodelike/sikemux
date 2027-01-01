#!/usr/bin/env bash
# Sign the app scripts/build-mac.sh built, notarize it, and pack the updater
# archive and the DMG around it. It runs only Apple's tools, this repository's
# scripts and a pinned Tauri CLI, never the build's dependencies, and never runs
# what it signs.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd -P)"
VERSION="${1:-}"
NOTARIZED="${RELEASE_NOTARIZED:-0}"
# shellcheck source=scripts/release-shape.sh
source "$ROOT/scripts/release-shape.sh"

fail() {
  echo "Release signing failed: $*" >&2
  exit 1
}

[[ -n "$VERSION" ]] || { echo "Usage: $0 <version>" >&2; exit 2; }
[[ "$NOTARIZED" == "0" || "$NOTARIZED" == "1" ]] || fail "RELEASE_NOTARIZED must be 0 or 1"
[[ "$(uname -s)" == "Darwin" ]] || fail "macOS is required"
[[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]] || fail "TAURI_SIGNING_PRIVATE_KEY is not set"
if [[ "$NOTARIZED" == "1" ]]; then
  IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
  [[ -n "$IDENTITY" ]] || fail "APPLE_SIGNING_IDENTITY is not set"
  /usr/bin/security find-identity -v -p codesigning | grep -Fq "\"$IDENTITY\"" ||
    fail "APPLE_SIGNING_IDENTITY is not available in the keychain"
  if [[ -n "${APPLE_API_KEY:-}" && -n "${APPLE_API_ISSUER:-}" && -n "${APPLE_API_KEY_PATH:-}" ]]; then
    NOTARY=(--key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER")
  elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
    NOTARY=(--apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID")
  else
    fail "Apple notarization credentials are not configured"
  fi
  TIMESTAMP=(--timestamp)
else
  IDENTITY="${APPLE_SIGNING_IDENTITY:--}"
  TIMESTAMP=()
fi
# Each tool below gets only the secret it needs.
UPDATER_KEY="$TAURI_SIGNING_PRIVATE_KEY"
UPDATER_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
unset "${SIGNING_SECRETS[@]}"

APP_NAME="$(node scripts/app-metadata.mjs name)"
APP_IDENTIFIER="$(node scripts/app-metadata.mjs identifier)"
BUNDLE="$ROOT/target/release/bundle"
APP="$BUNDLE/macos/${APP_NAME}.app"
TAR="$BUNDLE/macos/${APP_NAME}.app.tar.gz"
SIG="$TAR.sig"
TAR_ZST="$BUNDLE/macos/${APP_NAME}.app.tar.zst"
SIG_ZST="$TAR_ZST.sig"
NOTCH_APP="$APP/Contents/Helpers/Sikemux Notch.app"
CORE_APP="$APP/Contents/Helpers/Sikemux Core.app"
CORE_LINK="$APP/Contents/MacOS/sikemux-host"
CORE_LINK_TARGET="$(node scripts/app-metadata.mjs core-link)"

WORK="$(mktemp -d)"
MOUNT=""
cleanup() {
  [[ -n "$MOUNT" ]] && /usr/bin/hdiutil detach "$MOUNT" -quiet >/dev/null 2>&1
  rm -rf "$WORK"
}
trap cleanup EXIT

# The app came from a machine that ran the dependencies. A link could point
# codesign or ditto at files outside it, and code this script does not know
# would ship signed without anyone choosing to. The one link allowed leads to
# the core, where installed `sikemux` commands point.
[[ -d "$APP" ]] || fail "missing $APP"
[[ -L "$CORE_LINK" && "$(readlink "$CORE_LINK")" == "$CORE_LINK_TARGET" ]] ||
  fail "Contents/MacOS/sikemux-host does not link to the bundled core"
[[ -z "$(find "$APP" ! -type f ! -type d ! -path "$CORE_LINK" -print -quit)" ]] ||
  fail "$APP holds something other than files, folders and the link to its core"
EXECUTABLE_NAME="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")"
expected_code="$(printf '%s\n' "Contents/Helpers/Sikemux Notch.app/Contents/MacOS/sikemux-notch" \
  "Contents/MacOS/$EXECUTABLE_NAME" "Contents/Helpers/Sikemux Core.app/Contents/MacOS/sikemux-host" | sort)"
found_code="$(cd "$APP" && find . -type f -print0 | while IFS= read -r -d '' file; do
  if /usr/bin/file -b "$file" | grep -q '^Mach-O'; then echo "${file#./}"; fi
done | sort)"
[[ "$found_code" == "$expected_code" ]] || fail "$APP carries other code than the app, its core and the notch helper: $found_code"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")" == "$APP_IDENTIFIER" ]] || fail "app identifier is wrong"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$CORE_APP/Contents/Info.plist")" == "$APP_IDENTIFIER.core" ]] || fail "core identifier is wrong"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$CORE_APP/Contents/Info.plist")" == "sikemux-host" ]] || fail "core executable is wrong"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist")" == "$VERSION" ]] || fail "app version is not $VERSION"
mkdir -p "$BUNDLE/dmg"
DMG="$BUNDLE/dmg/${APP_NAME}_${VERSION}_aarch64.dmg"

echo "→ Fetching Tauri CLI $TAURI_CLI_VERSION"
[[ "$(uname -m)" == arm64 ]] || fail "no pinned Tauri CLI for $(uname -m)"
TRIPLE=aarch64-apple-darwin
TAURI_CLI_SHA256=c0d45bb76b9501ee8871a1712bc8e45d0b6a97d0695e0de85b4477794f07682a
/usr/bin/curl -fsSL --retry 3 -o "$WORK/tauri-cli.zip" \
  "https://github.com/tauri-apps/tauri/releases/download/tauri-cli-v$TAURI_CLI_VERSION/cargo-tauri-$TRIPLE.zip"
[[ "$(/usr/bin/shasum -a 256 "$WORK/tauri-cli.zip" | cut -d ' ' -f 1)" == "$TAURI_CLI_SHA256" ]] ||
  fail "the Tauri CLI download does not match its pinned hash"
/usr/bin/ditto -x -k "$WORK/tauri-cli.zip" "$WORK/tauri-cli"
TAURI_CLI="$WORK/tauri-cli/cargo-tauri"

notarize() {
  local status
  echo "→ Notarizing $(basename "$1")"
  status="$(/usr/bin/xcrun notarytool submit "$1" "${NOTARY[@]}" --wait --output-format json |
    node -e 'process.stdout.write(JSON.parse(require("fs").readFileSync(0, "utf8")).status ?? "")')" ||
    fail "could not submit $1 for notarization"
  [[ "$status" == "Accepted" ]] || fail "Apple did not accept $1 for notarization: $status"
}

pack_dmg() {
  local out="$1"
  local layout="$WORK/dmg-layout"
  rm -rf "$layout" "$WORK/layout.dmg" "$WORK/packed.dmg" "$WORK/volume"
  mkdir -p "$layout/.background"
  /usr/bin/ditto "$APP" "$layout/$APP_NAME.app"
  ln -s /Applications "$layout/Applications"
  /usr/bin/ditto "$ROOT/packaging/dmg/background.tiff" "$layout/.background/background.tiff"
  /usr/bin/ditto "$ROOT/packaging/dmg/DS_Store" "$layout/.DS_Store"
  /usr/bin/ditto "$APP/Contents/Resources/icon.icns" "$layout/.VolumeIcon.icns"
  /usr/bin/hdiutil create -volname "$APP_NAME" -srcfolder "$layout" -fs HFS+ -format UDRW -ov -quiet "$WORK/layout.dmg" ||
    fail "could not lay out $out"
  MOUNT="$WORK/volume"
  mkdir "$MOUNT"
  /usr/bin/hdiutil attach "$WORK/layout.dmg" -readwrite -nobrowse -noautoopen -mountpoint "$MOUNT" -quiet ||
    fail "could not mount $out"
  /usr/bin/SetFile -a C "$MOUNT" || fail "could not give $out its icon"
  if [[ ! -f "$MOUNT/.DS_Store" ]] ||
    ! /usr/bin/cmp -s "$MOUNT/.DS_Store" "$ROOT/packaging/dmg/DS_Store"; then
    fail "the DMG layout is not packaging/dmg/DS_Store"
  fi
  rm -rf "$MOUNT/.fseventsd" "$MOUNT/.Trashes"
  /usr/bin/hdiutil detach "$MOUNT" -quiet || fail "could not unmount the DMG"
  MOUNT=""
  /usr/bin/hdiutil convert "$WORK/layout.dmg" -format ULMO -o "$WORK/packed.dmg" -ov -quiet || fail "could not pack $out"
  mv -f "$WORK/packed.dmg" "$out"
  rm -rf "$layout" "$WORK/layout.dmg" "$WORK/volume"
}

echo "→ Signing $APP_NAME.app as $IDENTITY"
if [[ "$IDENTITY" == "-" ]]; then
  # macOS refuses to launch an ad hoc signature that claims a team's keychain group.
  rm -f "$APP/Contents/embedded.provisionprofile" "$CORE_APP/Contents/embedded.provisionprofile"
  cp "$ROOT/packaging/Entitlements.plist" "$WORK/app.entitlements"
  cp "$ROOT/packaging/Entitlements.plist" "$WORK/core.entitlements"
else
  # The profiles let the app and its core claim the keychain group they share.
  /usr/bin/ditto "$ROOT/packaging/macos/sikemux-developer-id.provisionprofile" "$APP/Contents/embedded.provisionprofile"
  /usr/bin/ditto "$ROOT/packaging/macos/sikemux-core-developer-id.provisionprofile" "$CORE_APP/Contents/embedded.provisionprofile"
  "$ROOT/scripts/mac-entitlements.sh" app >"$WORK/app.entitlements"
  "$ROOT/scripts/mac-entitlements.sh" core >"$WORK/core.entitlements"
fi
# macOS 15 codesign defaults to 4 KB CodeDirectory pages; arm64 uses 16 KB hardware pages (~590 KB smaller DMG).
/usr/bin/codesign --force --options runtime --pagesize 16384 ${TIMESTAMP[@]+"${TIMESTAMP[@]}"} --sign "$IDENTITY" "$NOTCH_APP"
/usr/bin/codesign --force --options runtime --pagesize 16384 ${TIMESTAMP[@]+"${TIMESTAMP[@]}"} \
  --entitlements "$WORK/core.entitlements" --sign "$IDENTITY" "$CORE_APP"
/usr/bin/codesign --force --options runtime --pagesize 16384 ${TIMESTAMP[@]+"${TIMESTAMP[@]}"} \
  --entitlements "$WORK/app.entitlements" --sign "$IDENTITY" "$APP"
/usr/bin/codesign --verify --deep --strict --verbose=2 "$APP" || fail "app signature is invalid"
command -v libdeflate-gzip >/dev/null || fail "libdeflate-gzip is missing: brew install libdeflate"
command -v zstd >/dev/null || fail "zstd is missing: brew install zstd"
if [[ "$NOTARIZED" == "1" ]]; then
  # Check both ULMO DMG and updater archive budgets before Apple notarization so oversized
  # builds fail in seconds instead of waiting 15-45 min on notarytool.
  echo "→ Checking DMG and updater archive size budgets before notarization"
  pack_dmg "$WORK/preflight.dmg"
  PREFLIGHT_BYTES="$(file_size_bytes "$WORK/preflight.dmg")"
  rm -f "$WORK/preflight.dmg"
  check_dmg_size_budget "Pre-notarization ULMO DMG" "$PREFLIGHT_BYTES" "$PRENOTARIZE_STAPLE_OVERHEAD_BYTES" ||
    fail "pre-notarization ULMO DMG exceeds hard cap"
  PREFLIGHT_TAR_INFO="$(measure_updater_archive_bytes "$APP")"
  read -r PREFLIGHT_TAR_BYTES _ <<<"$PREFLIGHT_TAR_INFO"
  check_update_size_budget "Pre-notarization updater archive (.tar.gz)" "$PREFLIGHT_TAR_BYTES" "$PRENOTARIZE_STAPLE_OVERHEAD_BYTES" ||
    fail "pre-notarization updater archive exceeds hard cap"
  PREFLIGHT_ZST_BYTES="$(measure_updater_zst_archive_bytes "$APP")"
  check_update_zst_size_budget "Pre-notarization updater archive (.tar.zst)" "$PREFLIGHT_ZST_BYTES" "$PRENOTARIZE_STAPLE_OVERHEAD_BYTES" ||
    fail "pre-notarization updater zstd archive exceeds hard cap"
  /usr/bin/ditto -c -k --keepParent "$APP" "$WORK/app.zip"
  notarize "$WORK/app.zip"
  /usr/bin/xcrun stapler staple "$APP" || fail "could not staple the notarization ticket to the app"
fi

echo "→ Packing and signing the updater archives"
rm -f "$TAR" "$SIG" "$TAR_ZST" "$SIG_ZST"
# The updater drops the first path component of every entry, so the archive
# holds the app alone, without macOS metadata entries beside it.
# Publish both .tar.gz (for already-installed clients during the dual-publish
# rollout) and .tar.zst (--long=27, preferred by updated clients).
COPYFILE_DISABLE=1 /usr/bin/tar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
  -cf - -C "$(dirname "$APP")" "$(basename "$APP")" | libdeflate-gzip -12 >"$TAR"
TAR_BYTES="$(file_size_bytes "$TAR")"
check_update_size_budget "Updater archive ($(basename "$TAR"))" "$TAR_BYTES" || fail "$TAR exceeds hard cap"
TAURI_SIGNING_PRIVATE_KEY="$UPDATER_KEY" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$UPDATER_KEY_PASSWORD" \
  "$TAURI_CLI" signer sign --app-version "$VERSION" "$TAR" >/dev/null
node "$ROOT/scripts/verify-updater-signature.mjs" "$TAR" "$SIG" "$VERSION"

pack_updater_zst_archive "$APP" "$TAR_ZST"
TAR_ZST_BYTES="$(file_size_bytes "$TAR_ZST")"
check_update_zst_size_budget "Updater archive ($(basename "$TAR_ZST"))" "$TAR_ZST_BYTES" || fail "$TAR_ZST exceeds hard cap"
TAURI_SIGNING_PRIVATE_KEY="$UPDATER_KEY" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$UPDATER_KEY_PASSWORD" \
  "$TAURI_CLI" signer sign --app-version "$VERSION" "$TAR_ZST" >/dev/null
node "$ROOT/scripts/verify-updater-signature.mjs" "$TAR_ZST" "$SIG_ZST" "$VERSION"

echo "→ Packing the signed app in $(basename "$DMG")"
pack_dmg "$DMG"
DMG_BYTES="$(file_size_bytes "$DMG")"
if [[ "$NOTARIZED" == "1" ]]; then
  check_dmg_size_budget "Pre-notarization signed ULMO DMG" "$DMG_BYTES" "$PRENOTARIZE_STAPLE_OVERHEAD_BYTES" ||
    fail "$DMG exceeds hard cap before notarization"
  /usr/bin/codesign --force --timestamp --sign "$IDENTITY" "$DMG" || fail "could not sign $DMG"
  notarize "$DMG"
  /usr/bin/xcrun stapler staple "$DMG" || fail "could not staple the notarization ticket to $DMG"
  DMG_BYTES="$(file_size_bytes "$DMG")"
  check_dmg_size_budget "Final stapled ULMO DMG ($(basename "$DMG"))" "$DMG_BYTES" || fail "$DMG exceeds hard cap"
else
  check_dmg_size_budget "ULMO DMG ($(basename "$DMG"))" "$DMG_BYTES" || fail "$DMG exceeds hard cap"
fi

echo "✓ Signed $APP_NAME $VERSION"
echo "  $APP"
echo "  $DMG"
echo "  $TAR"
echo "  $SIG"
echo "  $TAR_ZST"
echo "  $SIG_ZST"
