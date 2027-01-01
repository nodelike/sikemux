#!/usr/bin/env bash
# What a macOS release holds, its two-tier size budgets, and who signs it, for
# the scripts that build, sign and check one. Sourced; it runs nothing.
# shellcheck disable=SC2034

# Published beside the app, which downloads them when first used, so they stay out of it.
PUBLISHED_HELPERS=(sikemux-voice sikemux-sim sikemux-desktop)
MAC_TARGET=aarch64-apple-darwin
PUBLISHED_HELPER_FILES=("${PUBLISHED_HELPERS[@]/%/-$MAC_TARGET}")

# Two-tier macOS release size budgets (ratcheted down in Phases 1 & 2):
# - Soft budget: warns (+ ::warning:: annotation) without failing the build.
# - Hard cap: fails the build non-zero.
# ULMO DMG uses SI MB (matches README / sikemux.com); updater archives use MiB.
DMG_SOFT_BUDGET_BYTES=33000000
DMG_HARD_CAP_BYTES=35000000
UPDATE_SOFT_BUDGET_BYTES=$((41 * 1024 * 1024))
UPDATE_HARD_CAP_BYTES=$((44 * 1024 * 1024))
UPDATE_ZST_SOFT_BUDGET_BYTES=$((31 * 1024 * 1024))
UPDATE_ZST_HARD_CAP_BYTES=$((34 * 1024 * 1024))
# zstd long-distance matching window log (2^27 = 128 MiB) matches across the
# app and bundled core Mach-O binaries; must stay <= ZSTD_WINDOW_LOG_MAX in updates.rs.
UPDATER_ZSTD_WINDOW_LOG=27

# Conservative lower-bound size overhead added after pre-upload / pre-notarization
# checks: two provisioning profiles (~25 KB) + 3 Developer ID CMS signatures (~30 KB)
# + Apple notarization staple ticket (~16 KB). Final post-notarization checks enforce
# the exact budgets with zero overhead offset.
PRESIGN_OVERHEAD_BYTES=65536
PRENOTARIZE_STAPLE_OVERHEAD_BYTES=16384
# Standard gzip -9 packs ~1.3 MB larger than libdeflate-gzip -12; allow 2 MiB slack
# when libdeflate-gzip is absent during local pre-sign checks so we never false-fail.
GZIP_FALLBACK_SLACK_BYTES=$((2 * 1024 * 1024))

TEAM=D577WD6Z5U
TAURI_CLI_VERSION=2.12.0
# No build sees these; each signing tool gets only the one it needs.
SIGNING_SECRETS=(TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
  APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH)

file_size_bytes() {
  local path="$1"
  if [[ "$(uname -s)" == "Darwin" ]]; then
    /usr/bin/stat -f%z "$path"
  else
    stat -c%s "$path"
  fi
}

format_size_bytes() {
  local bytes="$1" unit="${2:-MB}"
  if [[ "$unit" == "MiB" ]]; then
    awk -v b="$bytes" 'BEGIN { printf "%.2f MiB", b / 1048576 }'
  else
    awk -v b="$bytes" 'BEGIN { printf "%.2f MB", b / 1000000 }'
  fi
}

# Check an artifact's byte size against a two-tier soft/hard budget.
# Usage: check_size_budget <label> <actual_bytes> <soft_bytes> <hard_bytes> [MB|MiB] [overhead_bytes]
check_size_budget() {
  local label="$1" actual="$2" soft="$3" hard="$4" unit="${5:-MB}" overhead="${6:-0}"
  local effective actual_h effective_h soft_h hard_h detail msg
  [[ "$actual" =~ ^[0-9]+$ && "$soft" =~ ^[0-9]+$ && "$hard" =~ ^[0-9]+$ && "$overhead" =~ ^-?[0-9]+$ ]] || {
    echo "Size budget error: non-integer size argument for $label (actual=$actual soft=$soft hard=$hard overhead=$overhead)" >&2
    return 1
  }
  effective=$((actual + overhead))
  if ((effective < 0)); then
    effective=0
  fi
  actual_h="$(format_size_bytes "$actual" "$unit")"
  soft_h="$(format_size_bytes "$soft" "$unit")"
  hard_h="$(format_size_bytes "$hard" "$unit")"
  if ((overhead > 0)); then
    effective_h="$(format_size_bytes "$effective" "$unit")"
    detail="${actual} bytes (${actual_h}; +${overhead} B est. overhead = ${effective} bytes / ${effective_h})"
  elif ((overhead < 0)); then
    effective_h="$(format_size_bytes "$effective" "$unit")"
    detail="${actual} bytes (${actual_h}; ${overhead} B fallback slack = ${effective} bytes / ${effective_h})"
  else
    detail="${actual} bytes (${actual_h})"
  fi

  echo "→ ${label} is ${detail} (soft budget ${soft_h}, hard cap ${hard_h})"
  if ((effective > hard)); then
    msg="${label} is ${detail}, exceeding hard cap ${hard} bytes (${hard_h})"
    echo "::error::${msg}"
    echo "Size budget error: ${msg}" >&2
    return 1
  elif ((effective > soft)); then
    msg="${label} is ${detail}, over soft budget ${soft} bytes (${soft_h}; hard cap ${hard_h})"
    echo "::warning::${msg}"
    return 0
  fi
  return 0
}

check_dmg_size_budget() {
  local label="$1" actual="$2" overhead="${3:-0}"
  check_size_budget "$label" "$actual" "$DMG_SOFT_BUDGET_BYTES" "$DMG_HARD_CAP_BYTES" "MB" "$overhead"
}

check_update_size_budget() {
  local label="$1" actual="$2" overhead="${3:-0}"
  check_size_budget "$label" "$actual" "$UPDATE_SOFT_BUDGET_BYTES" "$UPDATE_HARD_CAP_BYTES" "MiB" "$overhead"
}

check_update_zst_size_budget() {
  local label="$1" actual="$2" overhead="${3:-0}"
  check_size_budget "$label" "$actual" "$UPDATE_ZST_SOFT_BUDGET_BYTES" "$UPDATE_ZST_HARD_CAP_BYTES" "MiB" "$overhead"
}

# Pack an .app bundle into a .tar.zst updater archive with cross-binary long-distance matching.
pack_updater_zst_archive() {
  local app_path="$1" out_path="$2"
  COPYFILE_DISABLE=1 /usr/bin/tar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
    -cf - -C "$(dirname "$app_path")" "$(basename "$app_path")" |
    zstd -19 "--long=$UPDATER_ZSTD_WINDOW_LOG" -T0 --quiet -f -o "$out_path"
}

# Measure zstd -19 --long=27 updater archive byte size for an .app bundle without writing it to disk.
measure_updater_zst_archive_bytes() {
  local app_path="$1"
  COPYFILE_DISABLE=1 /usr/bin/tar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
    -cf - -C "$(dirname "$app_path")" "$(basename "$app_path")" |
    zstd -19 "--long=$UPDATER_ZSTD_WINDOW_LOG" -T0 -c | wc -c | tr -d '[:space:]'
}

# Measure compressed updater archive byte size for an .app bundle without writing it to disk.
# Prints "<bytes> <compressor>".
measure_updater_archive_bytes() {
  local app_path="$1" bytes compressor
  if command -v libdeflate-gzip >/dev/null 2>&1; then
    compressor="libdeflate-gzip"
    bytes="$(COPYFILE_DISABLE=1 /usr/bin/tar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
      -cf - -C "$(dirname "$app_path")" "$(basename "$app_path")" | libdeflate-gzip -12 | wc -c | tr -d '[:space:]')"
  else
    compressor="gzip"
    bytes="$(COPYFILE_DISABLE=1 /usr/bin/tar --no-mac-metadata --no-xattrs --no-acls --no-fflags \
      -cf - -C "$(dirname "$app_path")" "$(basename "$app_path")" | gzip -9 | wc -c | tr -d '[:space:]')"
  fi
  printf '%s %s\n' "$bytes" "$compressor"
}
