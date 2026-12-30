#!/usr/bin/env bash
# Check whether sikemux/sikemux-release already completed green Checks macOS run(s)
# covering the needed macOS check areas for an exact 40-char commit SHA.
# Prints updated GitHub Actions key=value lines and always fails closed on errors.
set -euo pipefail

if [[ $# -ne 5 ]]; then
  echo "Usage: $0 <sha> <need_gpui> <need_backdrop> <need_helpers> <need_simulator>" >&2
  exit 2
fi

sha="$1"
need_gpui="$2"
need_backdrop="$3"
need_helpers="$4"
need_simulator="$5"
repo="${ORCHESTRATOR_REPO:-sikemux/sikemux-release}"
token="${GH_TOKEN:-${RELEASE_ORCHESTRATOR_TOKEN:-}}"

emit() {
  # checks-macos.yml only runs backdrop checks when run_gpui is also true.
  if [[ "$need_backdrop" == "true" ]]; then
    need_gpui="true"
  fi
  local macos_passed=false
  if [[ "$need_gpui" == "false" && "$need_backdrop" == "false" && "$need_helpers" == "false" && "$need_simulator" == "false" ]]; then
    macos_passed=true
  fi
  printf 'macos_passed=%s\n' "$macos_passed"
  printf 'need_gpui=%s\n' "$need_gpui"
  printf 'need_backdrop=%s\n' "$need_backdrop"
  printf 'need_helpers=%s\n' "$need_helpers"
  printf 'need_simulator=%s\n' "$need_simulator"
  printf 'matched_runs=%s\n' "${matched_runs:-}"
}

matched_runs=""

if [[ "$need_gpui" == "false" && "$need_backdrop" == "false" && "$need_helpers" == "false" && "$need_simulator" == "false" ]]; then
  emit
  exit 0
fi

if [[ -z "$token" ]] || ! [[ "$sha" =~ ^[0-9a-f]{40}$ ]]; then
  emit
  exit 0
fi

runs_json="$(GH_TOKEN="$token" gh api "repos/$repo/actions/workflows/checks-macos.yml/runs?status=success&per_page=30" 2>/dev/null || true)"
if [[ -z "$runs_json" ]]; then
  emit
  exit 0
fi

matching_runs="$(jq -r --arg sha "$sha" '
  (.workflow_runs // [])
  | map(select(
      .status == "completed" and
      .conclusion == "success" and
      ((.display_title // "") | (startswith("Checks macOS " + $sha + " ") or contains("(checks-" + $sha + "-")))
    ))
  | sort_by(.created_at) | reverse
  | .[] | "\(.id)\t\(.html_url // "")"
' <<<"$runs_json" 2>/dev/null || true)"

while IFS=$'\t' read -r run_id run_url; do
  [[ -n "$run_id" ]] || continue
  jobs_json="$(GH_TOKEN="$token" gh api "repos/$repo/actions/runs/$run_id/jobs?per_page=50" 2>/dev/null || true)"
  [[ -n "$jobs_json" ]] || continue

  eval_line="$(jq -r '
    def job_ok($jobs; $name):
      $jobs | any(.name == $name and .status == "completed" and .conclusion == "success");
    def mac_step_ok($jobs; $step):
      $jobs | any(
        (.name | startswith("Run macOS checks (")) and
        .status == "completed" and
        .conclusion == "success" and
        ((.steps // []) | any(.name == $step and .conclusion == "success"))
      );
    def sim_ok($jobs):
      $jobs | any(
        (.name | startswith("iOS Simulator helper (")) and
        .status == "completed" and
        .conclusion == "success" and
        ((.steps // []) | any(.name == "Drive a real simulator and the fixture app as an agent would" and .conclusion == "success"))
      );
    (.jobs // []) as $jobs
    | (job_ok($jobs; "Validate source commit and check selection") and job_ok($jobs; "macOS checks gate")) as $valid
    | if $valid then
        "\(mac_step_ok($jobs; "Run GPUI app Rust tests"))|\(mac_step_ok($jobs; "Compare each backdrop\u0027s still frame on the Mac with the phones\u0027 shaders"))|\(mac_step_ok($jobs; "Build the notch, voice, and desktop helpers") and mac_step_ok($jobs; "Run desktop helper unit tests on macOS"))|\(sim_ok($jobs))"
      else
        "false|false|false|false"
      end
  ' <<<"$jobs_json" 2>/dev/null || echo "false|false|false|false")"

  IFS='|' read -r gpui_ok backdrop_ok helpers_ok sim_ok <<<"$eval_line"
  used=0
  if [[ "$need_gpui" == "true" && "$gpui_ok" == "true" ]]; then
    need_gpui="false"
    used=1
  fi
  if [[ "$need_backdrop" == "true" && "$backdrop_ok" == "true" ]]; then
    need_backdrop="false"
    used=1
  fi
  if [[ "$need_helpers" == "true" && "$helpers_ok" == "true" ]]; then
    need_helpers="false"
    used=1
  fi
  if [[ "$need_simulator" == "true" && "$sim_ok" == "true" ]]; then
    need_simulator="false"
    used=1
  fi
  if (( used )); then
    entry="${run_url:-$run_id}"
    matched_runs="${matched_runs:+${matched_runs}, }${entry}"
  fi
  if [[ "$need_gpui" == "false" && "$need_backdrop" == "false" && "$need_helpers" == "false" && "$need_simulator" == "false" ]]; then
    break
  fi
done <<<"$matching_runs"

emit
