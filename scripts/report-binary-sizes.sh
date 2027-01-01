#!/usr/bin/env bash
# Measure already-built binaries (raw + gzip -6), compare against an optional
# cached baseline JSON, emit ::warning:: annotations on single-commit regressions
# (> 400 KiB raw or > 150 KiB compressed), write a Markdown summary table to
# GITHUB_STEP_SUMMARY, and optionally save an updated baseline. Always exits 0.
set -euo pipefail

baseline=""
write_baseline=""
current_sha="${GITHUB_SHA:-unknown}"
title="Binary sizes"
raw_warn_bytes=$((400 * 1024))
gz_warn_bytes=$((150 * 1024))
entries=()

while (($# > 0)); do
  case "$1" in
    --baseline|--write-baseline|--sha|--title|--raw-warn-bytes|--gz-warn-bytes)
      if (($# < 2)); then
        echo "Ignoring option without value: $1" >&2
        shift
        continue
      fi
      case "$1" in
        --baseline) baseline="$2" ;;
        --write-baseline) write_baseline="$2" ;;
        --sha) current_sha="$2" ;;
        --title) title="$2" ;;
        --raw-warn-bytes) raw_warn_bytes="$2" ;;
        --gz-warn-bytes) gz_warn_bytes="$2" ;;
      esac
      shift 2
      ;;
    --*) echo "Ignoring unknown option: $1" >&2; shift ;;
    *) entries+=("$1"); shift ;;
  esac
done

if ((${#entries[@]} == 0)); then
  echo "No binaries specified for size reporting; skipping." >&2
  exit 0
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 not available; skipping binary size report." >&2
  exit 0
fi

python3 - "$baseline" "$write_baseline" "$current_sha" "$title" "$raw_warn_bytes" "$gz_warn_bytes" "${GITHUB_STEP_SUMMARY:-}" "${entries[@]}" <<'PY' || true
from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys


def parse_nonneg_int(raw: str, default: int) -> int:
    try:
        val = int(raw)
        return val if val >= 0 else default
    except ValueError:
        return default


def is_plain_int(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def fmt_mib(num_bytes: int) -> str:
    return f"{num_bytes / 1048576:.2f} MiB"


def fmt_delta_kib(delta: int | None) -> str:
    if delta is None:
        return "—"
    if delta == 0:
        return "±0.0 KiB"
    sign = "+" if delta > 0 else "-"
    return f"{sign}{abs(delta) / 1024:.1f} KiB"


def gzip_size_bytes(file_path: pathlib.Path) -> int:
    proc = subprocess.Popen(
        ["gzip", "-6", "-c", "--", str(file_path)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    total = 0
    assert proc.stdout is not None
    while True:
        chunk = proc.stdout.read(1024 * 1024)
        if not chunk:
            break
        total += len(chunk)
    _, stderr = proc.communicate()
    if proc.returncode != 0:
        raise RuntimeError(f"gzip failed for {file_path}: {stderr.decode('utf-8', 'replace').strip()}")
    return total


def main() -> None:
    baseline_path = sys.argv[1]
    write_baseline_path = sys.argv[2]
    current_sha = sys.argv[3] or "unknown"
    title = sys.argv[4] or "Binary sizes"
    raw_warn_bytes = parse_nonneg_int(sys.argv[5], 400 * 1024)
    gz_warn_bytes = parse_nonneg_int(sys.argv[6], 150 * 1024)
    summary_path = sys.argv[7]
    entry_args = sys.argv[8:]

    baseline_data: dict | None = None
    if baseline_path:
        bp = pathlib.Path(baseline_path)
        if bp.is_file():
            try:
                loaded = json.loads(bp.read_text(encoding="utf-8"))
                if isinstance(loaded, dict) and isinstance(loaded.get("binaries"), dict):
                    baseline_data = loaded
                else:
                    print(f"Ignoring malformed baseline JSON at {baseline_path}", file=sys.stderr)
            except Exception as exc:
                print(f"Ignoring unreadable baseline JSON at {baseline_path}: {exc}", file=sys.stderr)

    raw_sha = baseline_data.get("sha") if baseline_data else None
    base_sha = raw_sha if isinstance(raw_sha, str) else ""
    base_short = base_sha[:9] if base_sha else ""
    base_binaries = baseline_data.get("binaries", {}) if baseline_data else {}

    measured: dict[str, dict[str, int]] = {}
    rows: list[tuple[str, int, int | None, int, int | None, str]] = []
    warnings: list[str] = []

    for item in entry_args:
        if "=" in item:
            label, raw_path = item.split("=", 1)
        else:
            raw_path = item
            label = os.path.basename(item)
        file_path = pathlib.Path(raw_path)
        if not file_path.is_file():
            print(f"Skipping missing binary {label} ({raw_path})", file=sys.stderr)
            continue
        try:
            raw_bytes = file_path.stat().st_size
            gz_bytes = gzip_size_bytes(file_path)
        except Exception as exc:
            print(f"Skipping unreadable binary {label} ({raw_path}): {exc}", file=sys.stderr)
            continue
        measured[label] = {"raw_bytes": raw_bytes, "gz_bytes": gz_bytes}

        prev = base_binaries.get(label) if isinstance(base_binaries, dict) else None
        delta_raw: int | None = None
        delta_gz: int | None = None
        status = "ok"
        if (
            isinstance(prev, dict)
            and is_plain_int(prev.get("raw_bytes"))
            and is_plain_int(prev.get("gz_bytes"))
        ):
            delta_raw = raw_bytes - prev["raw_bytes"]
            delta_gz = gz_bytes - prev["gz_bytes"]
            if delta_raw > raw_warn_bytes or delta_gz > gz_warn_bytes:
                status = "⚠️ regression"
                reasons = []
                if delta_raw > raw_warn_bytes:
                    reasons.append(f"raw {fmt_delta_kib(delta_raw)} (> +{raw_warn_bytes // 1024} KiB)")
                if delta_gz > gz_warn_bytes:
                    reasons.append(f"gzip {fmt_delta_kib(delta_gz)} (> +{gz_warn_bytes // 1024} KiB)")
                ref_note = f" vs baseline {base_short}" if base_short else ""
                warnings.append(
                    f"Binary size regression in {label}{ref_note}: {', '.join(reasons)} "
                    f"(now {fmt_mib(raw_bytes)} raw / {fmt_mib(gz_bytes)} gzip)"
                )
        rows.append((label, raw_bytes, delta_raw, gz_bytes, delta_gz, status))

    if not rows:
        print("No built binaries found for size reporting.", file=sys.stderr)
        return

    heading = f"### {title}"
    if base_short:
        heading += f" (vs `{base_short}`)"
    else:
        heading += " (no cached baseline yet)"

    lines = [
        heading,
        "",
        "| Binary | Raw | Raw Δ | Gzip (-6) | Gzip Δ | Status |",
        "| --- | ---: | ---: | ---: | ---: | --- |",
    ]
    for label, raw_bytes, delta_raw, gz_bytes, delta_gz, status in rows:
        lines.append(
            f"| `{label}` | {fmt_mib(raw_bytes)} ({raw_bytes:,} B) | {fmt_delta_kib(delta_raw)} "
            f"| {fmt_mib(gz_bytes)} ({gz_bytes:,} B) | {fmt_delta_kib(delta_gz)} | {status} |"
        )

    report = "\n".join(lines) + "\n"
    sys.stdout.write(report)
    for warning in warnings:
        sys.stdout.write(f"::warning::{warning}\n")

    if summary_path:
        try:
            with open(summary_path, "a", encoding="utf-8") as handle:
                handle.write("\n" + report)
        except OSError as exc:
            print(f"Could not append to GITHUB_STEP_SUMMARY: {exc}", file=sys.stderr)

    if write_baseline_path:
        try:
            out_path = pathlib.Path(write_baseline_path)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            payload = {
                "schema_version": 1,
                "sha": current_sha,
                "binaries": measured,
            }
            out_path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        except OSError as exc:
            print(f"Could not write baseline JSON to {write_baseline_path}: {exc}", file=sys.stderr)


try:
    main()
except Exception as exc:
    print(f"Binary size report failed (non-fatal): {exc}", file=sys.stderr)
PY
