#!/usr/bin/env bash
# Gives the checked-out commit of main its nightly version and notes, and prints the version.
# The version is the next stable release's, then -nightly. and the count of commits since the
# last stable release left main, so every commit has its own and later commits have higher ones.
set -euo pipefail

cd "$(dirname "$0")/.."
REPO=nodelike/sikemux

version="${1:-}"
if [[ -z "$version" ]]; then
  from="$(node -p 'require("./package.json").version')"
  core="${from%%-*}"
  while git rev-parse -q --verify "refs/tags/v$core" >/dev/null; do
    IFS=. read -r major minor patch <<<"$core"
    core="$major.$minor.$((patch + 1))"
  done
  stable="$(git tag -l 'v[0-9]*' --sort=-v:refname | grep -v -- - | head -1)"
  version="$core-nightly.$(git rev-list --count "$(git merge-base HEAD "$stable")..HEAD")"
fi
last="$(
  git tag -l 'v*-nightly.*' --merged HEAD --no-contains HEAD --sort=-v:refname \
    | awk -v self="v$version" '!found && $0 != self { print; found = 1 }'
)"

scripts/set-version.sh "$version"

{
  printf '# Sikemux v%s\n\n' "$version"
  # shellcheck disable=SC2016
  printf 'Built from [`%s`](https://github.com/%s/commit/%s) on main.\n' "$(git rev-parse --short HEAD)" "$REPO" "$(git rev-parse HEAD)"
  if [[ -n "$last" ]]; then
    printf '\n## New since %s\n\n' "${last#v}"
    news="$(node scripts/release-notes.mjs app "$last" HEAD --nightly)"
    nothing="Nothing you'd notice in the app changed."
    printf '%s\n' "${news:-$nothing}"
    printf "\nFor the complete patch history, compare [\`%s...v%s\`](https://github.com/%s/compare/%s...v%s).\n" \
      "$last" "$version" "$REPO" "$last" "$version"
  fi
} >RELEASE_NOTES.md

# Multi-release changelog, per-release contributor counts, and compact inline avatars so
# What's new opens in 0ms across any installed-version range without asking GitHub.
node scripts/release-history.mjs "$version" HEAD --nightly >RELEASE_CHANGES.md

echo "$version"
