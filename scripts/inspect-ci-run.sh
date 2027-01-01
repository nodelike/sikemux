#!/usr/bin/env bash
# Inspect a CI workflow run attempt and report whether all Linux checks passed,
# whether macOS checks passed or are starved waiting on GitHub hosted runners,
# and which macOS check areas still need verification.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "Usage: $0 <run_id> <attempt>" >&2
  exit 2
fi

run_id="$1"
attempt="$2"
repo="${GH_REPO:-${GITHUB_REPOSITORY:-}}"
[[ -n "$repo" ]] || {
  echo "GH_REPO or GITHUB_REPOSITORY is required" >&2
  exit 2
}

jobs_json="$(gh api --paginate "repos/$repo/actions/runs/$run_id/attempts/$attempt/jobs?per_page=100" --jq '.jobs[]' | jq -s '.')" || exit 2

jq -r '
  def is_macos:
    (.name == "GPUI app tests") or
    (.name == "Notch and voice helpers") or
    (.name == "iOS Simulator helper") or
    (.name == "macOS checks (sikemux-release)") or
    ((.labels // []) | any(startswith("macos")));

  def is_green_or_skipped:
    .status == "completed" and (.conclusion == "success" or .conclusion == "skipped");

  def is_unacquired_cancel:
    .status == "completed" and .conclusion == "cancelled" and
    ((.runner_name // "") == "") and ((.steps // []) | length == 0);

  def is_unacquired_queued:
    (.status == "queued" or .status == "waiting" or .status == "pending") and
    ((.runner_name // "") == "");

  def job($name):
    [.[] | select(.name == $name)] | first;

  . as $all
  | ($all | map(select(is_macos | not))) as $linux
  | ($all | map(select(is_macos))) as $macos
  | (job("macOS checks (sikemux-release)")) as $orch
  | ($orch != null and ($orch.status != "completed" or $orch.conclusion != "skipped")) as $uses_orch
  | (
      ((job("What changed") | . != null and .status == "completed" and .conclusion == "success")) and
      ((job("Frontend quality, build, and tests") | . != null and .status == "completed" and .conclusion == "success")) and
      ((job("Phones in the stores") | . != null and .status == "completed" and .conclusion == "success")) and
      ((job("Rust formatting, lint, and tests") | . != null and is_green_or_skipped)) and
      ((job("GPUI app tests") != null) and (job("Notch and voice helpers") != null) and (job("iOS Simulator helper") != null)) and
      (
        ($linux | any((.name | startswith("Linux packages")) and .conclusion == "success") | not) or
        ($linux | any((.name | startswith("Install the Linux packages")) and .status == "completed" and .conclusion == "success"))
      )
    ) as $has_required_linux
  | ($has_required_linux and ($linux | all(is_green_or_skipped))) as $linux_passed
  | (if $uses_orch then ($orch.status == "completed" and $orch.conclusion == "success") | not
     else ((job("GPUI app tests") | . != null and is_green_or_skipped) | not) end) as $need_gpui
  | $need_gpui as $need_backdrop
  | (if $uses_orch then ($orch.status == "completed" and $orch.conclusion == "success") | not
     else ((job("Notch and voice helpers") | . != null and is_green_or_skipped) | not) end) as $need_helpers
  | (if $uses_orch then ($orch.status == "completed" and $orch.conclusion == "success") | not
     else ((job("iOS Simulator helper") | . != null and is_green_or_skipped) | not) end) as $need_simulator
  | (($need_gpui | not) and ($need_helpers | not) and ($need_simulator | not)) as $macos_passed
  | ($macos | any(.status == "completed" and (is_green_or_skipped | not) and (is_unacquired_cancel | not))) as $macos_real_failure
  | ($macos | any(.status == "in_progress" or (.name == "macOS checks (sikemux-release)" and (.status == "queued" or .status == "waiting" or .status == "pending")))) as $macos_active
  | ($macos | any((.name != "macOS checks (sikemux-release)") and (is_unacquired_queued or is_unacquired_cancel))) as $macos_any_starved
  | ($linux_passed and ($macos_real_failure | not) and ($macos_active | not) and $macos_any_starved) as $macos_starved
  | "linux_passed=\($linux_passed)\nmacos_passed=\($macos_passed)\nmacos_starved=\($macos_starved)\nneed_gpui=\($need_gpui)\nneed_backdrop=\($need_backdrop)\nneed_helpers=\($need_helpers)\nneed_simulator=\($need_simulator)"
' <<<"$jobs_json"
