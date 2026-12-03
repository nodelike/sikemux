#!/usr/bin/env bash
set -euo pipefail

config="mobile/ios/.swift-format"
has_swift_format() {
  command -v xcrun >/dev/null 2>&1 && xcrun --find swift-format >/dev/null 2>&1
}

if [ "${1:-}" = --stdin ]; then
  file="${2:-}"
  if [[ "$file" == *.generated.swift ]] || ! has_swift_format; then
    exec cat
  fi
  exec xcrun swift-format format --configuration "$config" -
fi

if [ "${1:-}" = --files ]; then
  shift
  write=0
  if [ "${1:-}" = --write ]; then
    write=1
    shift
  fi
  has_swift_format || exit 0
  files=()
  for file; do
    if [[ "$file" == mobile/ios/*.swift && "$file" != *.generated.swift && -f "$file" ]]; then
      files+=("$file")
    fi
  done
  [ "${#files[@]}" -gt 0 ] || exit 0
  if [ "$write" = 1 ]; then
    exec xcrun swift-format format --in-place --configuration "$config" "${files[@]}"
  fi
  exec xcrun swift-format lint --strict --configuration "$config" "${files[@]}"
fi

echo "usage: $0 --files [--write] <file>... | --stdin <file>" >&2
exit 2
