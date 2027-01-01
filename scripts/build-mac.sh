#!/usr/bin/env bash
# Build and validate the macOS app bundle, ad hoc signed: the GPUI app, its core
# and the notch helper, laid out as every release since the core updater, so an
# installed build updates into it. A release signs it afterwards with
# scripts/sign-mac.sh, on a machine that never runs the build's dependencies.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd -P)"
APP_NAME="$(node scripts/app-metadata.mjs name)"
APP_VERSION="$(node scripts/app-metadata.mjs version)"
APP_IDENTIFIER="$(node scripts/app-metadata.mjs identifier)"
MINIMUM_MACOS="$(node scripts/app-metadata.mjs minimum-macos)"
ICON_ASSET="sikemux"

# shellcheck source=scripts/release-shape.sh
source "$ROOT/scripts/release-shape.sh"
CORE_LINK_TARGET="$(node scripts/app-metadata.mjs core-link)"

unset "${SIGNING_SECRETS[@]}"

# The Release workflow compiles the app and packs it on separate machines, so
# the app compiles while the core does: BUILD_STEP=compile, then BUILD_STEP=package.
STEP="${BUILD_STEP:-all}"
[[ "$STEP" == "all" || "$STEP" == "compile" || "$STEP" == "package" ]] || {
  echo "BUILD_STEP must be compile or package" >&2
  exit 2
}

"$ROOT/scripts/icons.sh"
# A release builds the voice and simulator helpers first and signs them; they
# are published beside the app, never inside it.
if [[ "${FROM_RELEASE:-0}" != "1" && "$STEP" != "package" ]]; then
  for helper in "${PUBLISHED_HELPERS[@]}"; do
    node "$ROOT/scripts/build-${helper#sikemux-}-helper.mjs"
  done
fi
prune_local_target() {
  if [[ "${FROM_RELEASE:-0}" == "1" || "${GITHUB_ACTIONS:-}" == "true" || "${RUNNER_ENVIRONMENT:-}" == "self-hosted" ]]; then
    if [[ -x "$ROOT/scripts/prune-rust-caches.sh" ]]; then
      "$ROOT/scripts/prune-rust-caches.sh" --local-only --local-target "$ROOT/target" --max-age-hours 24 --max-gb 18 || true
    fi
  fi
}

GPUI="$ROOT/app"
if [[ "$STEP" != "package" ]]; then
  echo "→ cargo build --release --locked --bin sikemux"
  (cd "$GPUI" && cargo build --release --locked --bin sikemux)
fi
if [[ "$STEP" == "compile" ]]; then
  prune_local_target
  exit 0
fi
node "$ROOT/scripts/build-notch-helper.mjs"
node "$ROOT/scripts/build-core.mjs"

BUNDLE="$ROOT/target/release/bundle"
APP_PATH="$BUNDLE/macos/${APP_NAME}.app"
PLIST="$APP_PATH/Contents/Info.plist"

fail() {
  echo "macOS bundle verification failed: $*" >&2
  exit 1
}

echo "→ Assembling $APP_NAME.app"
rm -rf "$APP_PATH" "$BUNDLE/dmg"
mkdir -p "$APP_PATH/Contents/MacOS" "$APP_PATH/Contents/Resources" "$APP_PATH/Contents/Helpers" "$BUNDLE/dmg"
/usr/bin/ditto "$ROOT/target/release/sikemux" "$APP_PATH/Contents/MacOS/sikemux"
/usr/bin/ditto "$ROOT/packaging/binaries/core/Helpers/Sikemux Core.app" "$APP_PATH/Contents/Helpers/Sikemux Core.app"
/usr/bin/ditto "$ROOT/packaging/binaries/notch/Sikemux Notch.app" "$APP_PATH/Contents/Helpers/Sikemux Notch.app"
ln -s "$CORE_LINK_TARGET" "$APP_PATH/Contents/MacOS/sikemux-host"
/usr/bin/ditto "$ROOT/packaging/icons/build/Assets.car" "$APP_PATH/Contents/Resources/Assets.car"
/usr/bin/ditto "$ROOT/packaging/icons/build/sikemux.icns" "$APP_PATH/Contents/Resources/icon.icns"
/usr/bin/ditto "$ROOT/packaging/ThirdPartyNotices.txt" "$APP_PATH/Contents/Resources/ThirdPartyNotices.txt"
/usr/libexec/PlistBuddy \
  -c "Add :CFBundleDevelopmentRegion string English" \
  -c "Add :CFBundleDisplayName string $APP_NAME" \
  -c "Add :CFBundleName string $APP_NAME" \
  -c "Add :CFBundleExecutable string sikemux" \
  -c "Add :CFBundleIconFile string icon.icns" \
  -c "Add :CFBundleIdentifier string $APP_IDENTIFIER" \
  -c "Add :CFBundleInfoDictionaryVersion string 6.0" \
  -c "Add :CFBundlePackageType string APPL" \
  -c "Add :CFBundleShortVersionString string $APP_VERSION" \
  -c "Add :CFBundleVersion string $APP_VERSION" \
  -c "Add :LSMinimumSystemVersion string $MINIMUM_MACOS" \
  -c "Add :NSHighResolutionCapable bool true" \
  -c "Merge $ROOT/packaging/Info.plist" \
  "$PLIST" >/dev/null
CODESIGN_ARGS=(--force --options runtime --entitlements "$ROOT/packaging/Entitlements.plist" --sign -)
[[ "$(uname -m)" == arm64 ]] && CODESIGN_ARGS+=(--pagesize 16384)
/usr/bin/codesign "${CODESIGN_ARGS[@]}" "$APP_PATH"


# Pack the ULMO DMG for local builds, or a throwaway preflight DMG for release builds so
# oversized bundles abort in seconds before uploading artifacts or calling Apple notarytool.
LAYOUT="$(mktemp -d)"
VOLUME=""
cleanup_dmg() {
  if [[ -n "$VOLUME" ]]; then
    /usr/bin/hdiutil detach "$VOLUME" -quiet >/dev/null 2>&1 || true
  fi
  rm -rf "$LAYOUT" "$LAYOUT.rw.dmg" "$LAYOUT.volume" "$LAYOUT.preflight.dmg"
}
trap cleanup_dmg EXIT

if [[ "${FROM_RELEASE:-0}" != "1" ]]; then
  DMG="$BUNDLE/dmg/${APP_NAME}_${APP_VERSION}_aarch64.dmg"
else
  DMG="$LAYOUT.preflight.dmg"
fi
mkdir "$LAYOUT/.background"
/usr/bin/ditto "$APP_PATH" "$LAYOUT/$APP_NAME.app"
ln -s /Applications "$LAYOUT/Applications"
/usr/bin/ditto "$ROOT/packaging/dmg/background.tiff" "$LAYOUT/.background/background.tiff"
/usr/bin/ditto "$ROOT/packaging/dmg/DS_Store" "$LAYOUT/.DS_Store"
/usr/bin/ditto "$ROOT/packaging/icons/build/sikemux.icns" "$LAYOUT/.VolumeIcon.icns"
/usr/bin/hdiutil create -volname "$APP_NAME" -srcfolder "$LAYOUT" -fs HFS+ -format UDRW -ov -quiet "$LAYOUT.rw.dmg" ||
  fail "could not lay out the DMG"
VOLUME="$LAYOUT.volume"
mkdir "$VOLUME"
/usr/bin/hdiutil attach "$LAYOUT.rw.dmg" -readwrite -nobrowse -noautoopen -mountpoint "$VOLUME" -quiet || fail "could not mount the DMG"
/usr/bin/SetFile -a C "$VOLUME" || fail "could not give the DMG its icon"
/usr/bin/hdiutil detach "$VOLUME" -quiet || fail "could not unmount the DMG"
VOLUME=""
/usr/bin/hdiutil convert "$LAYOUT.rw.dmg" -format ULMO -o "$DMG" -ov -quiet || fail "could not pack $DMG"
rm -rf "$LAYOUT.rw.dmg" "$LAYOUT.volume"
DMG_BYTES="$(file_size_bytes "$DMG")"
if [[ "${FROM_RELEASE:-0}" != "1" ]]; then
  check_dmg_size_budget "ULMO DMG ($(basename "$DMG"))" "$DMG_BYTES" || fail "$DMG exceeds hard cap"
else
  rm -f "$DMG"
  check_dmg_size_budget "Pre-sign ULMO DMG" "$DMG_BYTES" "$PRESIGN_OVERHEAD_BYTES" ||
    fail "pre-sign ULMO DMG exceeds hard cap (aborting before upload/notarization)"
fi

echo "→ Checking pre-sign updater archive size budgets"
PREFLIGHT_TAR_INFO="$(measure_updater_archive_bytes "$APP_PATH")"
read -r PREFLIGHT_TAR_BYTES PREFLIGHT_TAR_COMPRESSOR <<<"$PREFLIGHT_TAR_INFO"
if [[ "$PREFLIGHT_TAR_COMPRESSOR" == "libdeflate-gzip" ]]; then
  TAR_OVERHEAD="$PRESIGN_OVERHEAD_BYTES"
else
  TAR_OVERHEAD=$((PRESIGN_OVERHEAD_BYTES - GZIP_FALLBACK_SLACK_BYTES))
fi
check_update_size_budget "Pre-sign updater archive ($PREFLIGHT_TAR_COMPRESSOR)" "$PREFLIGHT_TAR_BYTES" "$TAR_OVERHEAD" ||
  fail "pre-sign updater archive exceeds hard cap (aborting before upload/notarization)"
if command -v zstd >/dev/null 2>&1; then
  PREFLIGHT_ZST_BYTES="$(measure_updater_zst_archive_bytes "$APP_PATH")"
  check_update_zst_size_budget "Pre-sign updater archive (zstd -19 --long=$UPDATER_ZSTD_WINDOW_LOG)" "$PREFLIGHT_ZST_BYTES" "$PRESIGN_OVERHEAD_BYTES" ||
    fail "pre-sign updater zstd archive exceeds hard cap (aborting before upload/notarization)"
else
  echo "  ! zstd not installed locally; skipping pre-sign .tar.zst budget check (brew install zstd)" >&2
fi

[[ -d "$APP_PATH" ]] || fail "missing app at $APP_PATH"
[[ -f "$PLIST" ]] || fail "missing $PLIST"
[[ -s "$APP_PATH/Contents/Resources/Assets.car" ]] || fail "missing or empty Assets.car"
/usr/bin/cmp -s "$ROOT/packaging/icons/build/Assets.car" "$APP_PATH/Contents/Resources/Assets.car" || fail "bundled Assets.car differs from the generated asset catalog"
/usr/bin/plutil -lint "$PLIST" >/dev/null || fail "invalid Info.plist"

plist_value() {
  /usr/libexec/PlistBuddy -c "Print :$1" "$PLIST" 2>/dev/null || true
}

[[ "$(plist_value CFBundleIconName)" == "$ICON_ASSET" ]] || fail "CFBundleIconName is not $ICON_ASSET"
[[ "$(plist_value CFBundleShortVersionString)" == "$APP_VERSION" ]] || fail "CFBundleShortVersionString does not match $APP_VERSION"
[[ "$(plist_value CFBundleIdentifier)" == "$APP_IDENTIFIER" ]] || fail "CFBundleIdentifier does not match $APP_IDENTIFIER"

EXECUTABLE_NAME="$(plist_value CFBundleExecutable)"
[[ -n "$EXECUTABLE_NAME" ]] || fail "CFBundleExecutable is missing"
EXECUTABLE="$APP_PATH/Contents/MacOS/$EXECUTABLE_NAME"
[[ -x "$EXECUTABLE" ]] || fail "bundle executable is missing or not executable"
ARCHS="$(/usr/bin/lipo -archs "$EXECUTABLE")"
[[ -n "$ARCHS" ]] || fail "could not determine executable architecture"
CORE_APP="$APP_PATH/Contents/Helpers/Sikemux Core.app"
CLI_EXECUTABLE="$CORE_APP/Contents/MacOS/sikemux-host"
[[ -x "$CLI_EXECUTABLE" && ! -L "$CLI_EXECUTABLE" ]] || fail "bundled core is missing or not executable"
[[ "$(readlink "$APP_PATH/Contents/MacOS/sikemux-host")" == "$CORE_LINK_TARGET" ]] ||
  fail "Contents/MacOS/sikemux-host does not link to the bundled core"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$CORE_APP/Contents/Info.plist")" == "$APP_IDENTIFIER.core" ]] ||
  fail "the core's CFBundleIdentifier is not $APP_IDENTIFIER.core"
CORE_SIGNATURE="$(/usr/bin/codesign -dv "$CORE_APP" 2>&1)"
grep -qx "Identifier=$APP_IDENTIFIER.core" <<<"$CORE_SIGNATURE" || fail "the core is not signed as $APP_IDENTIFIER.core"
grep -q 'flags=.*runtime' <<<"$CORE_SIGNATURE" || fail "the core lacks the hardened runtime"
CLI_ARCHS="$(/usr/bin/lipo -archs "$CLI_EXECUTABLE")"
[[ "$CLI_ARCHS" == "$ARCHS" ]] || fail "core architecture ($CLI_ARCHS) differs from app ($ARCHS)"
[[ -s "$CORE_APP/Contents/Resources/sikemux_pi_tools.ts" ]] || fail "bundled Pi browser extension is missing"
# Fails when a binary links a library from the build machine's package manager.
# Such binaries pass codesign verification but fail at launch on user machines
# (or under library-validation Team ID checks).
check_libraries() {
  local libraries
  libraries="$(/usr/bin/otool -L "$1")"
  if grep -Eq '^[[:space:]]+(/opt/homebrew|/usr/local|/opt/local)/' <<<"$libraries"; then
    echo "$libraries" >&2
    fail "$2 links to a package-manager library"
  fi
}
# The published helpers must be built and signed but stay out of the app.
for helper in "${PUBLISHED_HELPERS[@]}"; do
  executable="$ROOT/packaging/binaries/$helper-$MAC_TARGET"
  [[ -x "$executable" ]] || fail "$helper is missing or not executable"
  [[ ! -e "$APP_PATH/Contents/MacOS/$helper" ]] || fail "$helper is bundled in the app"
  /usr/bin/codesign --verify --strict "$executable" || fail "$helper signature is invalid"
  grep -q 'flags=.*runtime' <<<"$(/usr/bin/codesign -dv "$executable" 2>&1)" || fail "$helper lacks the hardened runtime"
  [[ "$(/usr/bin/lipo -archs "$executable")" == "$ARCHS" ]] || fail "$helper architecture differs from the app's ($ARCHS)"
  check_libraries "$executable" "$helper"
done
NOTCH_APP="$APP_PATH/Contents/Helpers/Sikemux Notch.app"
NOTCH_EXECUTABLE="$NOTCH_APP/Contents/MacOS/sikemux-notch"
[[ -x "$NOTCH_EXECUTABLE" ]] || fail "notch helper is missing or not executable"
/usr/bin/codesign --verify --strict "$NOTCH_APP" || fail "notch helper signature is invalid"
NOTCH_ARCHS="$(/usr/bin/lipo -archs "$NOTCH_EXECUTABLE")"
[[ "$NOTCH_ARCHS" == "$ARCHS" ]] || fail "notch helper architecture ($NOTCH_ARCHS) differs from app ($ARCHS)"
check_libraries "$EXECUTABLE" "bundle executable"
check_libraries "$CLI_EXECUTABLE" "the core"

# Test kits build the app with `drive`, which answers to a socket instead of the person and
# leaves this text in what it builds.
for code in "$EXECUTABLE" "$CLI_EXECUTABLE"; do
  if /usr/bin/grep -aqF -e "window driver could not listen" "$code"; then
    fail "$code was built with a test kit's feature (drive)"
  fi
done

# Only starting the bundled core proves it survives the hardened runtime: the
# copy built beside it is signed without it and starts whether or not the
# bundle would. An empty agent id is the earliest thing its tools MCP server
# checks.
TOOLS_START="$(SIKEMUX_TOOLS_AGENT_ID='' "$CLI_EXECUTABLE" --tools-mcp 2>&1 || true)"
if ! grep -Fq "Missing SIKEMUX_TOOLS_AGENT_ID" <<<"$TOOLS_START"; then
  echo "$TOOLS_START" >&2
  fail "bundled tools MCP server does not start"
fi

# The signed helpers must still start under the hardened runtime.
for helper in "${PUBLISHED_HELPERS[@]}"; do
  "$ROOT/packaging/binaries/$helper-$MAC_TARGET" --version | grep -Fq "$helper" || fail "signed $helper does not start"
done

# A release requires a structurally valid ad hoc signature before it signs the app again.
if /usr/bin/codesign --verify --deep --strict --verbose=2 "$APP_PATH" 2>/dev/null; then
  echo "  ✓ code signature is structurally valid"
elif [[ "${FROM_RELEASE:-0}" == "1" ]]; then
  /usr/bin/codesign --verify --deep --strict --verbose=2 "$APP_PATH" >&2 || true
  fail "codesign verification failed"
else
  echo "  ! local app is not fully code signed (release.sh enforces signing)" >&2
fi

echo ""
echo "✓ Verified macOS bundle"
echo "  app: $APP_PATH"
echo "  version: $APP_VERSION"
echo "  architectures: $ARCHS"
echo "  core: $CLI_EXECUTABLE ($CLI_ARCHS)"
if [[ "${FROM_RELEASE:-0}" != "1" ]]; then
  echo "  ! note: local ad-hoc build uses $APP_IDENTIFIER (cdhash-pinned); do not grant it macOS TCC permissions (Accessibility/Input Monitoring/Screen Recording) or it will poison /Applications/$APP_NAME.app until reset. Use \`pnpm dev\` (Sikemux Dev) for local runs." >&2
fi
prune_local_target
