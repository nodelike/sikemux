#!/usr/bin/env bash
# Builds the core's phone client (crates/sikemux-mobile) for Android as
# libsikemux_mobile.so into mobile/android/app/src/main/jniLibs, generates
# Kotlin UniFFI bindings into mobile/android/app/build/generated/uniffi, and
# runs the wire-type and icon generators. A core another checkout built from
# the same Rust is cloned from ~/.cache/sikemux-phone-core instead of built again.
#   build-core.sh [--profile dev|mobile] [--abis arm64-v8a,x86_64] [--skip-codegen]
set -euo pipefail

android="$(cd "$(dirname "$0")/.." && pwd)"
repo="$(cd "$android/../.." && pwd)"
export PATH="$repo/scripts/bin:$HOME/.cargo/bin:$PATH"

profile="dev"
abis_csv="arm64-v8a,x86_64"
skip_codegen=0

while [ $# -gt 0 ]; do
  case "$1" in
    --profile)
      if [ $# -lt 2 ]; then
        echo "build-core.sh: --profile requires a value (dev|mobile)" >&2
        exit 2
      fi
      profile="$2"
      shift 2
      ;;
    --abis)
      if [ $# -lt 2 ]; then
        echo "build-core.sh: --abis requires a comma-separated list" >&2
        exit 2
      fi
      abis_csv="$2"
      shift 2
      ;;
    --skip-codegen)
      skip_codegen=1
      shift
      ;;
    -h|--help)
      echo "Usage: build-core.sh [--profile dev|mobile] [--abis arm64-v8a,x86_64] [--skip-codegen]"
      exit 0
      ;;
    *)
      echo "build-core.sh: unknown argument $1" >&2
      exit 2
      ;;
  esac
done

case "$profile" in
  dev|mobile) ;;
  debug) profile="dev" ;;
  *)
    echo "build-core.sh: unsupported profile '$profile' (expected dev or mobile)" >&2
    exit 2
    ;;
esac

IFS=',' read -r -a abis <<< "$abis_csv"
if [ "${#abis[@]}" -eq 0 ]; then
  echo "build-core.sh: --abis must list at least one ABI" >&2
  exit 2
fi

ndk_args=()
for abi in "${abis[@]}"; do
  case "$abi" in
    arm64-v8a|x86_64|armeabi-v7a|x86) ;;
    *)
      echo "build-core.sh: unsupported ABI '$abi'" >&2
      exit 2
      ;;
  esac
  ndk_args+=(-t "$abi")
done

if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  sdk_root="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"
  if [ -d "$sdk_root/ndk/27.1.12297006" ]; then
    export ANDROID_NDK_HOME="$sdk_root/ndk/27.1.12297006"
  elif [ -d "$sdk_root/ndk" ]; then
    latest_ndk="$(find "$sdk_root/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
    if [ -n "$latest_ndk" ]; then
      export ANDROID_NDK_HOME="$latest_ndk"
    fi
  fi
fi

cd "$repo"

if [ -z "${SIKEMUX_PHONE_CORE_BUILD:-}" ]; then
  if [ "$skip_codegen" -eq 0 ]; then
    node scripts/generate-wire-types.mjs
    node scripts/generate-android-icons.mjs
    node scripts/generate-android-buddies.mjs
  fi
  abis_key="$(printf '%s\n' "${abis[@]}" | sort -u | paste -sd '+' -)"
  ndk_rev="unknown"
  if [ -n "${ANDROID_NDK_HOME:-}" ] && [ -f "$ANDROID_NDK_HOME/source.properties" ]; then
    ndk_rev="$(sed -n 's/^Pkg\.Revision[[:space:]]*=[[:space:]]*//p' "$ANDROID_NDK_HOME/source.properties" | head -n 1)"
  elif [ -n "${ANDROID_NDK_HOME:-}" ]; then
    ndk_rev="$(basename "$ANDROID_NDK_HOME")"
  fi
  exec python3 "$repo/mobile/scripts/phone-core.py" \
    --kind "android-$profile-$abis_key" --extra "ndk=$ndk_rev" \
    --out mobile/android/app --stamp build/core.key \
    --keep src/main/jniLibs build/generated/uniffi \
    -- env SIKEMUX_PHONE_CORE_BUILD=1 "$android/scripts/build-core.sh" \
      --profile "$profile" --abis "$abis_csv" --skip-codegen
fi

jni_libs="$android/app/src/main/jniLibs"
uniffi_out="$android/app/build/generated/uniffi"

rm -rf "$jni_libs"
mkdir -p "$jni_libs" "$uniffi_out"

# Android cdylib linker flags (including --version-script and 16 KB page alignment) live in
# crates/sikemux-mobile/build.rs so dependency crates share canonical kache/sccache keys.
cargo ndk "${ndk_args[@]}" -P 28 -o "$jni_libs" \
  build -p sikemux-mobile --lib --profile "$profile"

# cargo-ndk copies every cdylib produced in deps/ (such as unused iroh/iroh-relay .so
# artifacts); libsikemux_mobile.so links them statically, so keep only libsikemux_mobile.so.
for abi in "${abis[@]}"; do
  abi_dir="$jni_libs/$abi"
  if [ -d "$abi_dir" ]; then
    find "$abi_dir" -maxdepth 1 -type f -name '*.so' ! -name 'libsikemux_mobile.so' -delete
  fi
done

first_so="$jni_libs/${abis[0]}/libsikemux_mobile.so"
if [ ! -f "$first_so" ]; then
  echo "build-core.sh: expected $first_so after cargo ndk build" >&2
  exit 1
fi

rm -rf "$uniffi_out"
mkdir -p "$uniffi_out"

cargo run -q -p sikemux-mobile --features bindgen --bin uniffi-bindgen -- \
  generate --no-format --config "$android/scripts/uniffi.toml" --library "$first_so" --language kotlin --out-dir "$uniffi_out"

echo "Built $jni_libs (${abis_csv}, profile=$profile) and $uniffi_out"
if [[ "${GITHUB_ACTIONS:-}" == "true" || "${RUNNER_ENVIRONMENT:-}" == "self-hosted" ]]; then
  target_dir="$(cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
  if [[ -x "$repo/scripts/prune-rust-caches.sh" ]]; then
    "$repo/scripts/prune-rust-caches.sh" --local-only --local-target "$target_dir" --max-age-hours 24 --max-gb 18 || true
  fi
fi
