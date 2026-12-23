#!/usr/bin/env bash
#
# Compile sikemux.icon → Liquid Glass Assets.car + legacy .icns under
# packaging/icons/build, in one pass, for build-mac.sh to put in the bundle.
#
# When packaging/icons/compiled matches the SHA-256 of packaging/icons/sikemux.icon
# and minimum-macos, copy those verified outputs instead of invoking actool (which
# crashes on macOS 15 runners under Xcode 26's AssetCatalogAgent-AssetRuntime).
# Run `./scripts/icons.sh --update` on macOS 26+ after editing sikemux.icon.
#
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd -P)"
ICON_SOURCE="$ROOT/packaging/icons/sikemux.icon"
ICON_COMPILED="$ROOT/packaging/icons/compiled"
ICON_BUILD="$ROOT/packaging/icons/build"
COMPILED_FILES=(Assets.car sikemux.icns PartialInfo.plist)

MODE=build
case "${1:-}" in
  "") ;;
  --check) MODE=check ;;
  --update) MODE=update ;;
  *)
    echo "Usage: $0 [--check|--update]" >&2
    exit 2
    ;;
esac

MINIMUM_MACOS="$(node scripts/app-metadata.mjs minimum-macos)"
SOURCE_HASH="$(
  node - "$ICON_SOURCE" "$MINIMUM_MACOS" <<'NODE'
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const root = process.argv[2];
const minMacos = process.argv[3];
const hash = crypto.createHash("sha256");
hash.update(`minimum-macos:${minMacos}\n`);

const walk = (dir) => {
  const entries = fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) =>
    a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
  );
  for (const entry of entries) {
    if (entry.name === ".DS_Store") continue;
    const full = path.join(dir, entry.name);
    const rel = path.relative(root, full).split(path.sep).join("/");
    if (entry.isDirectory()) {
      walk(full);
    } else if (entry.isFile()) {
      const data = fs.readFileSync(full);
      hash.update(`file:${rel}:${data.length}\n`);
      hash.update(data);
      hash.update("\n");
    }
  }
};

walk(root);
process.stdout.write(`${hash.digest("hex")}\n`);
NODE
)"

compiled_matches() {
  [[ -s "$ICON_COMPILED/source.sha256" ]] || return 1
  [[ "$(cat "$ICON_COMPILED/source.sha256")" == "$SOURCE_HASH" ]] || return 1
  local file
  for file in "${COMPILED_FILES[@]}"; do
    [[ -s "$ICON_COMPILED/$file" ]] || return 1
  done
}

build_matches_compiled() {
  [[ -s "$ICON_BUILD/.source-hash" ]] || return 1
  [[ "$(cat "$ICON_BUILD/.source-hash")" == "$SOURCE_HASH" ]] || return 1
  local file
  for file in "${COMPILED_FILES[@]}"; do
    cmp -s "$ICON_COMPILED/$file" "$ICON_BUILD/$file" || return 1
  done
}

if [[ "$MODE" == "check" ]]; then
  if compiled_matches; then
    exit 0
  fi
  echo "packaging/icons/compiled is missing or out of date with packaging/icons/sikemux.icon." >&2
  echo "Run ./scripts/icons.sh --update on macOS 26+ (Xcode 26+) and commit packaging/icons/compiled/." >&2
  exit 1
fi

if [[ "$MODE" == "build" ]] && compiled_matches; then
  if build_matches_compiled; then
    exit 0
  fi
  rm -rf "$ICON_BUILD"
  mkdir -p "$ICON_BUILD"
  for file in "${COMPILED_FILES[@]}"; do
    cp "$ICON_COMPILED/$file" "$ICON_BUILD/$file"
  done
  printf '%s\n' "$SOURCE_HASH" >"$ICON_BUILD/.source-hash"
  echo "  ✓ Using verified precompiled icons from packaging/icons/compiled"
  exit 0
fi

if [[ "$MODE" == "build" && -n "${CI:-}" ]]; then
  echo "packaging/icons/compiled is missing or out of date with packaging/icons/sikemux.icon." >&2
  echo "Run ./scripts/icons.sh --update on macOS 26+ (Xcode 26+) and commit packaging/icons/compiled/." >&2
  exit 1
fi

# actool takes a couple of seconds, so only a changed .icon source reruns it locally.
STAMP="$ICON_BUILD/.stamp"
if [[ "$MODE" == "build" && -f "$STAMP" && -s "$ICON_BUILD/Assets.car" && -s "$ICON_BUILD/sikemux.icns" ]]; then
  NEWEST_SRC="$(find "$ICON_SOURCE" -type f -newer "$STAMP" -print -quit)"
  if [[ -z "$NEWEST_SRC" && ! "$0" -nt "$STAMP" ]]; then
    echo "  ! packaging/icons/compiled is out of date; run ./scripts/icons.sh --update before committing" >&2
    exit 0
  fi
fi

echo "→ Compiling $ICON_SOURCE"
rm -rf "$ICON_BUILD"
mkdir -p "$ICON_BUILD"

# Space optimisation stores the flat icons for macOS before 26 with a denser
# codec. They are most of Assets.car, and it takes about 250 KB off the DMG.
actool "$ICON_SOURCE" \
  --compile "$ICON_BUILD" \
  --optimization space \
  --output-format human-readable-text \
  --notices --warnings --errors \
  --output-partial-info-plist "$ICON_BUILD/PartialInfo.plist" \
  --app-icon sikemux \
  --include-all-app-icons \
  --enable-on-demand-resources NO \
  --development-region en \
  --target-device mac \
  --minimum-deployment-target "$MINIMUM_MACOS" \
  --platform macosx >/dev/null

for file in "${COMPILED_FILES[@]}"; do
  if [[ ! -s "$ICON_BUILD/$file" ]]; then
    echo "actool did not produce $file" >&2
    exit 1
  fi
done

touch "$STAMP"
printf '%s\n' "$SOURCE_HASH" >"$ICON_BUILD/.source-hash"

if [[ "$MODE" == "update" ]]; then
  rm -rf "$ICON_COMPILED"
  mkdir -p "$ICON_COMPILED"
  for file in "${COMPILED_FILES[@]}"; do
    cp "$ICON_BUILD/$file" "$ICON_COMPILED/$file"
  done
  printf '%s\n' "$SOURCE_HASH" >"$ICON_COMPILED/source.sha256"
  echo "  ✓ Updated packaging/icons/compiled from sikemux.icon ($SOURCE_HASH)"
else
  echo "  ✓ Assets.car + sikemux.icns built from sikemux.icon"
  echo "  ! packaging/icons/compiled is out of date; run ./scripts/icons.sh --update before committing" >&2
fi
