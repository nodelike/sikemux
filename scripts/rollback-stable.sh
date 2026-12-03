#!/usr/bin/env bash
# Rolls back the latest stable release to a previous stable release: marks the broken latest
# release pulled as a prerelease, restores <prev-version> as the latest stable release, and
# refreshes the stable apt package suite.
#   scripts/rollback-stable.sh <prev-version> [--dry-run]
set -euo pipefail

cd "$(dirname "$0")/.."
REPO=nodelike/sikemux
export GH_REPO="$REPO"

usage() {
  echo "Usage: $0 <prev-version> [--dry-run]" >&2
  exit 2
}

fail() {
  echo "Rollback failed: $*" >&2
  exit 1
}

PREV=""
DRY_RUN=0

while (($# > 0)); do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    -h | --help) usage ;;
    --*) echo "Unknown option: $1" >&2; usage ;;
    *)
      [[ -z "$PREV" ]] || usage
      PREV="$1"
      shift
      ;;
  esac
done

[[ -n "$PREV" ]] || usage
PREV="${PREV#v}"
[[ "$PREV" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
  fail "v$PREV is not a stable version (expected X.Y.Z)"

target_json="$(gh release view "v$PREV" --json name,isPrerelease,assets)" ||
  fail "release v$PREV was not found"
[[ "$(jq -r .name <<<"$target_json")" != *"(pulled)" ]] ||
  fail "release v$PREV is marked pulled"
jq -e '.assets | any(.name == "latest.json")' >/dev/null <<<"$target_json" ||
  fail "release v$PREV is missing latest.json"
jq -e --arg dmg "Sikemux_${PREV}_aarch64.dmg" '.assets | any(.name == $dmg)' >/dev/null <<<"$target_json" ||
  fail "release v$PREV is missing Sikemux_${PREV}_aarch64.dmg"

CURRENT="$(gh release view --json tagName --jq '.tagName[1:]')" ||
  fail "could not determine current latest stable release"
[[ "$CURRENT" != "$PREV" ]] || fail "v$PREV is already the latest stable release"

echo "Rollback plan: v$CURRENT -> v$PREV"
echo "  1. gh release edit v$CURRENT --title \"v$CURRENT (pulled)\" --prerelease=true"
echo "  2. gh release edit v$PREV --prerelease=false --latest"
echo "  3. gh workflow run packages.yml -f suite=stable"

if [[ "$DRY_RUN" == "1" ]]; then
  echo "Dry run: no changes made on GitHub"
  exit 0
fi

gh release edit "v$CURRENT" --title "v$CURRENT (pulled)" --prerelease=true
gh release edit "v$PREV" --prerelease=false --latest
gh workflow run packages.yml -f suite=stable

echo "✓ Rolled back latest stable release to v$PREV (v$CURRENT marked pulled)"
echo "  Note: machines already on v$CURRENT stay on it until a newer stable ships (fix forward)."
echo "  Note: to also revert Homebrew, run packaging/homebrew/push-cask.sh $PREV <dmg> with HOMEBREW_TAP_SSH_KEY."
