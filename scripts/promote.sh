#!/usr/bin/env bash
# Promotes a published nightly tag onto release/<major.minor> without touching the working tree:
# creates the merge commit, updates package.json, Cargo.toml, Cargo.lock (via cargo metadata),
# and RELEASE_NOTES.md (via scripts/release-notes.mjs, stripping Nightly: lines), then pushes
# the release branch and v<version> tag.
#   scripts/promote.sh <nightly-tag> [version] [--dry-run] [--notes <file>]
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd -P)"

usage() {
  echo "Usage: $0 <nightly-tag> [version] [--dry-run] [--notes <file>]" >&2
  exit 2
}

fail() {
  echo "Promote failed: $*" >&2
  exit 1
}

NIGHTLY_TAG=""
VERSION=""
DRY_RUN=0
NOTES_FILE=""

while (($# > 0)); do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --notes)
      [[ $# -ge 2 ]] || usage
      NOTES_FILE="$2"
      shift 2
      ;;
    -h | --help) usage ;;
    --*) echo "Unknown option: $1" >&2; usage ;;
    *)
      if [[ -z "$NIGHTLY_TAG" ]]; then
        NIGHTLY_TAG="$1"
      elif [[ -z "$VERSION" ]]; then
        VERSION="$1"
      else
        usage
      fi
      shift
      ;;
  esac
done

[[ -n "$NIGHTLY_TAG" ]] || usage
[[ "$NIGHTLY_TAG" == v* ]] || NIGHTLY_TAG="v$NIGHTLY_TAG"
[[ "$NIGHTLY_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9]+$ ]] ||
  fail "$NIGHTLY_TAG is not a nightly tag (expected vX.Y.Z-nightly.N)"

if [[ -z "$VERSION" ]]; then
  VERSION="${NIGHTLY_TAG#v}"
  VERSION="${VERSION%%-nightly.*}"
else
  VERSION="${VERSION#v}"
fi
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] ||
  fail "v$VERSION is not a stable version (expected X.Y.Z)"

LINE="${VERSION%.*}"
RELEASE_BRANCH="release/$LINE"

for cmd in git node python3 cargo; do
  command -v "$cmd" >/dev/null || fail "missing required command: $cmd"
done

git fetch origin --tags --quiet
git fetch origin "refs/heads/$RELEASE_BRANCH:refs/remotes/origin/$RELEASE_BRANCH" --quiet 2>/dev/null || true

SRC="$(git rev-parse -q --verify "${NIGHTLY_TAG}^{commit}")" ||
  fail "tag $NIGHTLY_TAG was not found"
git merge-base --is-ancestor "$SRC" origin/main ||
  fail "$NIGHTLY_TAG ($SRC) is not on origin/main"

if git rev-parse -q --verify "refs/tags/v$VERSION" >/dev/null ||
  [[ -n "$(git ls-remote --tags origin "refs/tags/v$VERSION")" ]]; then
  fail "tag v$VERSION already exists"
fi

LAST_STABLE="$(git tag -l 'v[0-9]*' --sort=-v:refname | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -n 1 || true)"

if git rev-parse -q --verify "refs/remotes/origin/$RELEASE_BRANCH" >/dev/null; then
  BASE="$(git rev-parse "origin/$RELEASE_BRANCH^{commit}")"
  MERGE="$(git commit-tree "${SRC}^{tree}" -p "$BASE" -p "$SRC" \
    -m "merge: bring ${NIGHTLY_TAG} onto the ${LINE} line for v${VERSION}")"
else
  MERGE="$SRC"
fi

TMP="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP"
}
trap cleanup EXIT

mkdir -p "$TMP/work"
git archive "$SRC" | tar -x -C "$TMP/work"

VERSION="$VERSION" WORK="$TMP/work" python3 - <<'PY'
import json, os, pathlib, re

version = os.environ["VERSION"]
work = pathlib.Path(os.environ["WORK"])

pkg_path = work / "package.json"
pkg = json.loads(pkg_path.read_text())
pkg["version"] = version
pkg_path.write_text(json.dumps(pkg, indent=2) + "\n")

cargo_path = work / "Cargo.toml"
text = cargo_path.read_text()
updated, count = re.subn(r'(?m)^(version = ")[^"]+("\s*)$', rf'\g<1>{version}\2', text, count=1)
if count != 1:
    raise SystemExit("could not update [workspace.package] version in Cargo.toml")
cargo_path.write_text(updated)
PY

(
  cd "$TMP/work"
  cargo metadata --offline --format-version 1 >/dev/null 2>&1 ||
    cargo metadata --format-version 1 >/dev/null
  cargo metadata --offline --locked --no-deps --format-version 1 >/dev/null
) || fail "cargo metadata could not refresh and verify Cargo.lock for v$VERSION"

if [[ -n "$NOTES_FILE" ]]; then
  [[ -s "$NOTES_FILE" ]] || fail "notes file $NOTES_FILE is missing or empty"
  cp "$NOTES_FILE" "$TMP/notes.md"
  [[ "$(head -n 1 "$TMP/notes.md")" == "# Sikemux v$VERSION" ]] ||
    fail "$NOTES_FILE must start with '# Sikemux v$VERSION'"
else
  body=""
  if [[ -n "$LAST_STABLE" ]]; then
    body="$(node "$ROOT/scripts/release-notes.mjs" app "$LAST_STABLE" "$SRC")"
  fi
  {
    printf '# Sikemux v%s\n\n' "$VERSION"
    # shellcheck disable=SC2016
    printf 'Promoted from `%s`.\n\n' "$NIGHTLY_TAG"
    printf "## What's New\n\n"
    if [[ -n "$body" ]]; then
      printf '%s\n' "$body"
    else
      printf '%s\n' "- Maintenance release."
    fi
  } >"$TMP/notes.md"
fi

INDEX_FILE="$TMP/index"
GIT_INDEX_FILE="$INDEX_FILE" git read-tree "$MERGE"
put() {
  local blob
  blob="$(git hash-object -w "$2")"
  GIT_INDEX_FILE="$INDEX_FILE" git update-index --cacheinfo "100644,$blob,$1"
}
put package.json "$TMP/work/package.json"
put Cargo.toml "$TMP/work/Cargo.toml"
put Cargo.lock "$TMP/work/Cargo.lock"
put RELEASE_NOTES.md "$TMP/notes.md"
TREE="$(GIT_INDEX_FILE="$INDEX_FILE" git write-tree)"
BUMP="$(git commit-tree "$TREE" -p "$MERGE" -m "chore(release): prepare v${VERSION}")"

changed_files="$(git diff --name-only "$MERGE" "$BUMP")"
[[ -n "$changed_files" ]] || fail "promotion commit produced no changes"
while IFS= read -r path; do
  case "$path" in
    package.json | Cargo.toml | Cargo.lock | RELEASE_NOTES.md) ;;
    *) fail "unexpected file in promotion commit: $path" ;;
  esac
done <<<"$changed_files"

echo "Promoting $NIGHTLY_TAG ($SRC) -> v$VERSION on $RELEASE_BRANCH"
echo "  merge: $MERGE"
echo "  bump:  $BUMP"
echo
git diff --stat "$MERGE" "$BUMP"

if [[ "$DRY_RUN" == "1" ]]; then
  echo
  cat "$TMP/notes.md"
  echo
  echo "Dry run: skipped pushing $RELEASE_BRANCH and tagging v$VERSION"
  exit 0
fi

git push --atomic origin "${BUMP}:refs/heads/${RELEASE_BRANCH}" "${BUMP}:refs/tags/v${VERSION}" ||
  fail "could not push $RELEASE_BRANCH and tag v$VERSION to origin"
git tag "v${VERSION}" "$BUMP"
echo "✓ Pushed $RELEASE_BRANCH and tag v$VERSION"
