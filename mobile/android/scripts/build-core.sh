#!/usr/bin/env bash
# Builds the core's phone client (crates/sikemux-mobile) for Android as
# libsikemux_mobile.so into mobile/android/app/src/main/jniLibs, generates
# Kotlin UniFFI bindings into mobile/android/app/build/generated/uniffi, and
# runs the wire-type and icon generators.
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

if [ "$skip_codegen" -eq 0 ]; then
  node scripts/generate-wire-types.mjs
  node scripts/generate-android-icons.mjs
  node scripts/generate-android-buddies.mjs
fi

exports_map="$android/scripts/android-exports.map"
jni_libs="$android/app/src/main/jniLibs"
uniffi_out="$android/app/build/generated/uniffi"

mkdir -p "$jni_libs" "$uniffi_out"

android_rustflags="${RUSTFLAGS:-}"
android_rustflags="${android_rustflags:+$android_rustflags }-C link-arg=-Wl,--gc-sections -C link-arg=-Wl,--icf=safe -C link-arg=-Wl,--pack-dyn-relocs=android -C link-arg=-Wl,--undefined-version -C link-arg=-Wl,--version-script=$exports_map -C link-arg=-Wl,-z,max-page-size=16384"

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

RUSTFLAGS="$android_rustflags" cargo ndk "${ndk_args[@]}" -P 28 -o "$jni_libs" \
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
