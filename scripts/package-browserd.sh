#!/usr/bin/env bash
# Packs the optional Linux standalone headless browser companion (`sikemux-browserd`)
# installed by `install.sh --browser` and `sikemux host browser install`.
set -euo pipefail

cd "$(dirname "$0")/.."
ARCH_ARG="${1:?usage: $0 <x86_64|aarch64|arm64>}"
case "$ARCH_ARG" in
  x86_64) ASSET_ARCH="x86_64" ;;
  aarch64 | arm64) ASSET_ARCH="arm64" ;;
  *)
    echo "Browserd package failed: unsupported arch $ARCH_ARG (expected x86_64, aarch64, or arm64)" >&2
    exit 2
    ;;
esac

BINARY="${SIKEMUX_BROWSERD_BIN:-target/release/sikemux-browserd}"

fail() {
  echo "Browserd package failed: $*" >&2
  exit 1
}

[[ -x "$BINARY" ]] || fail "$BINARY is not built"
if ! ldd "$BINARY" | grep -Eq 'libwebkit2gtk-4\.1\.so'; then
  ldd "$BINARY" >&2
  fail "sikemux-browserd does not link libwebkit2gtk-4.1"
fi
scripts/check-glibc.sh app "$BINARY" || fail "sikemux-browserd needs a glibc newer than the oldest Linux app runtime"
"$BINARY" --version >/dev/null || fail "sikemux-browserd --version failed"
"$BINARY" --help >/dev/null || fail "sikemux-browserd --help failed"

OUT=target/browserd
mkdir -p "$OUT"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp "$BINARY" "$STAGE/sikemux-browserd"
chmod 0755 "$STAGE/sikemux-browserd"

ARCHIVE_NAME="sikemux-browserd-linux-${ASSET_ARCH}.tar.gz"
ASSET="$OUT/$ARCHIVE_NAME"
tar -czf "$ASSET" -C "$STAGE" sikemux-browserd
(
  cd "$OUT"
  sha256sum "$ARCHIVE_NAME" >"${ARCHIVE_NAME}.sha256"
)
echo "✓ $ASSET ($(du -h "$ASSET" | cut -f1))"
echo "✓ $ASSET.sha256 ($(cat "$ASSET.sha256"))"
