#!/usr/bin/env bash
# Keep only the newest Swatinem/rust-cache entry per (job, os, arch) on main,
# and safely prune stale local Cargo target/ artifacts when idle (holding Cargo's
# .cargo-lock files so an active build is never disturbed).
set -euo pipefail

LOCAL_ONLY=0
LOCAL_TARGET=""
MAX_AGE_HOURS="${PRUNE_LOCAL_MAX_AGE_HOURS:-24}"
MAX_GB="${PRUNE_LOCAL_MAX_GB:-18}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --local-only)
      LOCAL_ONLY=1
      shift
      ;;
    --local-target)
      LOCAL_TARGET="${2:?--local-target requires a directory}"
      shift 2
      ;;
    --max-age-hours)
      MAX_AGE_HOURS="${2:?--max-age-hours requires a number}"
      shift 2
      ;;
    --max-gb)
      MAX_GB="${2:?--max-gb requires a number}"
      shift 2
      ;;
    *)
      echo "usage: $0 [--local-only] [--local-target DIR] [--max-age-hours N] [--max-gb N]" >&2
      exit 2
      ;;
  esac
done

prune_cloud_caches() {
  : "${GH_TOKEN:?GH_TOKEN is required}"
  : "${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is required}"

  local caches stale
  caches="$(gh api --paginate "repos/$GITHUB_REPOSITORY/actions/caches?key=v0-rust-&ref=refs/heads/main&per_page=100" --jq '.actions_caches[]' | jq -s '.')"

  stale="$(jq -r '
    group_by(.key | sub("-[0-9a-f]{8}(-[0-9a-f]{8})?$"; ""))
    | map(sort_by(.created_at) | reverse | .[1:][])
    | .[]
    | "\(.id)\t\(.key)\t\(.size_in_bytes)"
  ' <<<"$caches")"

  [[ -n "$stale" ]] || return 0

  while IFS=$'\t' read -r id key bytes; do
    if gh api -X DELETE "repos/$GITHUB_REPOSITORY/actions/caches/$id" >/dev/null 2>&1; then
      echo "Pruned superseded cache $key ($((bytes / 1048576)) MiB)"
    fi
  done <<<"$stale"
}

prune_local_target() {
  local target_dir="$1"
  [[ -d "$target_dir" ]] || return 0
  command -v python3 >/dev/null 2>&1 || return 0

  python3 - "$target_dir" "$MAX_AGE_HOURS" "$MAX_GB" <<'PY'
import fcntl
import os
import shutil
import sys
import time
from pathlib import Path

target_dir = Path(sys.argv[1])
max_age_secs = max(0.0, float(sys.argv[2]) * 3600.0)
max_bytes = max(0, int(float(sys.argv[3]) * 1_000_000_000))
now = time.time()

PROFILE_MARKERS = ("deps", ".fingerprint", "incremental", "incremental.kache-auto", "build", "examples")
INTERMEDIATE_DIRS = ("deps", "incremental", "incremental.kache-auto", "build", ".fingerprint", "examples")


def safe_lstat(path: Path):
    try:
        return path.lstat()
    except OSError:
        return None


def looks_like_cargo_target(root: Path) -> bool:
    if (root / ".rustc_info.json").is_file() or (root / "CACHEDIR.TAG").is_file() or (root / ".cargo-lock").is_file():
        return True
    return bool(find_profiles(root))


def find_profiles(root: Path, depth: int = 0) -> list[Path]:
    found: list[Path] = []
    try:
        entries = list(os.scandir(root))
    except OSError:
        return found
    names = {entry.name for entry in entries}
    if any(marker in names for marker in ("deps", ".fingerprint", "incremental", "build")):
        found.append(root)
        return found
    if depth >= 2:
        return found
    for entry in entries:
        if entry.name.startswith("."):
            continue
        try:
            if entry.is_dir(follow_symlinks=False):
                found.extend(find_profiles(Path(entry.path), depth + 1))
        except OSError:
            continue
    return found


def find_cargo_locks(root: Path) -> list[Path]:
    locks: list[Path] = []
    seen: set[Path] = set()

    def walk(folder: Path, depth: int) -> None:
        candidate = folder / ".cargo-lock"
        if candidate.is_file() and candidate not in seen:
            seen.add(candidate)
            locks.append(candidate)
        if depth >= 2:
            return
        try:
            for entry in os.scandir(folder):
                if entry.name.startswith("."):
                    continue
                if entry.is_dir(follow_symlinks=False):
                    walk(Path(entry.path), depth + 1)
        except OSError:
            return

    walk(root, 0)
    top_lock = root / ".cargo-lock"
    if top_lock not in seen:
        locks.insert(0, top_lock)
    return locks


def acquire_locks(root: Path) -> list[int] | None:
    fds: list[int] = []
    try:
        for lock_path in find_cargo_locks(root):
            flags = os.O_RDWR | os.O_CREAT
            fd = os.open(str(lock_path), flags, 0o644)
            fds.append(fd)
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return fds
    except OSError:
        for fd in fds:
            try:
                os.close(fd)
            except OSError:
                pass
        return None


def entry_size(path: Path) -> int:
    st = safe_lstat(path)
    if st is None:
        return 0
    if not os.path.isdir(path) or os.path.islink(path):
        return st.st_size
    total = 0
    stack = [str(path)]
    while stack:
        current = stack.pop()
        try:
            with os.scandir(current) as it:
                for item in it:
                    try:
                        if item.is_symlink():
                            total += item.stat(follow_symlinks=False).st_size
                        elif item.is_dir(follow_symlinks=False):
                            stack.append(item.path)
                        else:
                            total += item.stat(follow_symlinks=False).st_size
                    except OSError:
                        continue
        except OSError:
            continue
    return total


def remove_path(path: Path) -> int:
    bytes_freed = entry_size(path)
    try:
        if path.is_symlink() or not path.is_dir():
            path.unlink()
        else:
            shutil.rmtree(path)
        return bytes_freed
    except OSError:
        return 0


def newest_touch(path: Path, inspect_children: bool = False) -> float:
    st = safe_lstat(path)
    if st is None:
        return now
    newest = max(st.st_mtime, st.st_atime)
    if inspect_children and not path.is_symlink() and path.is_dir():
        try:
            with os.scandir(path) as it:
                for child in it:
                    try:
                        cst = child.stat(follow_symlinks=False)
                        newest = max(newest, cst.st_mtime, cst.st_atime)
                    except OSError:
                        continue
        except OSError:
            pass
    return newest


def prune_unit_dir(folder: Path) -> int:
    if not folder.is_dir() or folder.is_symlink():
        return 0
    units: dict[str, list[Path]] = {}
    try:
        for entry in os.scandir(folder):
            stem = entry.name.split(".", 1)[0]
            unit = stem[3:] if stem.startswith("lib") else stem
            units.setdefault(unit, []).append(Path(entry.path))
    except OSError:
        return 0
    freed = 0
    for paths in units.values():
        last_used = max(newest_touch(p) for p in paths)
        if now - last_used > max_age_secs:
            for p in paths:
                freed += remove_path(p)
    return freed


def prune_subdir_entries(folder: Path) -> int:
    if not folder.is_dir() or folder.is_symlink():
        return 0
    freed = 0
    try:
        entries = list(os.scandir(folder))
    except OSError:
        return 0
    for entry in entries:
        path = Path(entry.path)
        if now - newest_touch(path, inspect_children=True) > max_age_secs:
            freed += remove_path(path)
    return freed


def trim_fingerprints(profile: Path) -> int:
    fp_root = profile / ".fingerprint"
    if not fp_root.is_dir() or fp_root.is_symlink():
        return 0

    def stems(folder_name: str) -> set[str]:
        folder = profile / folder_name
        try:
            return {entry.name.split(".", 1)[0] for entry in os.scandir(folder)}
        except OSError:
            return set()

    deps_stems = stems("deps")
    example_stems = stems("examples")
    try:
        builds = {entry.name for entry in os.scandir(profile / "build")}
    except OSError:
        builds = set()

    freed = 0
    try:
        fp_entries = list(os.scandir(fp_root))
    except OSError:
        return 0
    for entry in fp_entries:
        name = entry.name
        fp_dir = Path(entry.path)
        hash_part = name.rsplit("-", 1)[1] if "-" in name else name
        try:
            files = [child.name for child in os.scandir(fp_dir)]
        except OSError:
            continue
        drop = False
        lib_marker = next((f for f in files if f.startswith("lib-") and "." not in f), None)
        if lib_marker is not None:
            output = f"lib{lib_marker[4:]}-{hash_part}"
            if output not in deps_stems:
                drop = True
        else:
            ex_marker = next((f for f in files if f.startswith("example-") and "." not in f), None)
            if ex_marker is not None:
                output = f"{ex_marker[8:]}-{hash_part}"
                if output not in example_stems:
                    drop = True
            else:
                bin_marker = next((f for f in files if f.startswith("bin-") and "." not in f), None)
                if bin_marker is not None:
                    output = f"{bin_marker[4:]}-{hash_part}"
                    if output not in deps_stems:
                        drop = True
                elif any(
                    "." not in f and (f.startswith("run-build-script-") or f.startswith("build-script-"))
                    for f in files
                ) and name not in builds:
                    drop = True
        if drop:
            freed += remove_path(fp_dir)
    return freed


def profile_mtime(profile: Path) -> float:
    newest = newest_touch(profile)
    for sub in PROFILE_MARKERS:
        candidate = profile / sub
        if candidate.exists():
            newest = max(newest, newest_touch(candidate, inspect_children=True))
    return newest


if not looks_like_cargo_target(target_dir):
    sys.exit(0)

locks = acquire_locks(target_dir)
if locks is None:
    print(f"Skipped local Cargo target prune ({target_dir}): build lock active")
    sys.exit(0)

try:
    profiles = find_profiles(target_dir)
    freed = 0
    if max_age_secs > 0:
        for profile in profiles:
            freed += prune_unit_dir(profile / "deps")
            freed += prune_unit_dir(profile / "examples")
            freed += prune_subdir_entries(profile / "build")
            freed += prune_subdir_entries(profile / "incremental")
            freed += prune_subdir_entries(profile / "incremental.kache-auto" / "v2")
            freed += trim_fingerprints(profile)

    if max_bytes > 0:
        total = entry_size(target_dir)
        if total > max_bytes:
            # Clear Cargo intermediate directories only, keeping top-level binaries, dSYMs and bundle/.
            for profile in sorted(profiles, key=profile_mtime):
                if total <= max_bytes:
                    break
                for sub in INTERMEDIATE_DIRS:
                    path = profile / sub
                    if path.exists():
                        sub_freed = remove_path(path)
                        freed += sub_freed
                        total = max(0, total - sub_freed)
        remaining = total
    else:
        remaining = entry_size(target_dir) if freed > 0 else 0

    if freed > 0:
        print(
            f"Pruned local Cargo target {target_dir}: freed {freed / 1e9:.2f} GB "
            f"(now {remaining / 1e9:.2f} GB)"
        )
finally:
    for fd in locks:
        try:
            os.close(fd)
        except OSError:
            pass
PY
}

if [[ "$LOCAL_ONLY" == "0" ]]; then
  prune_cloud_caches
fi

if [[ "$LOCAL_ONLY" == "1" || -n "$LOCAL_TARGET" || "${PRUNE_LOCAL_TARGET:-0}" == "1" || "${RUNNER_ENVIRONMENT:-}" == "self-hosted" ]]; then
  prune_local_target "${LOCAL_TARGET:-${CARGO_TARGET_DIR:-$PWD/target}}"
fi
