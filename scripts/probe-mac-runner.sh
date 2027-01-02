#!/usr/bin/env bash
# Probe the private sikemux/sikemux-release orchestrator's self-hosted Mac runner
# (sikemux-mac-host) with a 5-second timeout and print GitHub Actions output lines:
#   mac_route=orchestrator|github
#   mac_build_mode=host|cloud|github
#   mac_cloud_runner=blacksmith-6vcpu-macos-26|macos-15
#   mac_probe_reason=...
set -euo pipefail

OVERRIDE="${MAC_RUNNER_OVERRIDE:-auto}"
TOKEN="${RELEASE_ORCHESTRATOR_TOKEN:-}"
ORCHESTRATOR_REPO="${ORCHESTRATOR_REPO:-sikemux/sikemux-release}"
HOST_RUNNER_NAME="${HOST_RUNNER_NAME:-sikemux-mac-host}"
CLOUD_RUNNER_DEFAULT="${CLOUD_RUNNER_DEFAULT:-blacksmith-6vcpu-macos-26}"
PROBE_TIMEOUT_SECONDS="${PROBE_TIMEOUT_SECONDS:-5}"

emit() {
  local route="$1" mode="$2" cloud="$3" reason="$4"
  printf 'mac_route=%s\n' "$route"
  printf 'mac_build_mode=%s\n' "$mode"
  printf 'mac_cloud_runner=%s\n' "$cloud"
  printf 'mac_probe_reason=%s\n' "$reason"
}

case "$OVERRIDE" in
  auto | host | blacksmith | github-macos-15) ;;
  *)
    echo "::error::Unsupported mac_runner override: $OVERRIDE (expected auto, host, blacksmith, or github-macos-15)" >&2
    exit 1
    ;;
esac

if [[ "$OVERRIDE" == "github-macos-15" ]]; then
  emit "github" "github" "macos-15" "Manual override selected github-macos-15"
  exit 0
fi

if [[ -z "$TOKEN" ]]; then
  emit "github" "github" "macos-15" "RELEASE_ORCHESTRATOR_TOKEN is not set; using emergency github macos-15 route"
  exit 0
fi

if [[ "$OVERRIDE" == "blacksmith" ]]; then
  emit "orchestrator" "cloud" "$CLOUD_RUNNER_DEFAULT" "Manual override selected $CLOUD_RUNNER_DEFAULT"
  exit 0
fi

if [[ "$OVERRIDE" == "host" ]]; then
  emit "orchestrator" "host" "$CLOUD_RUNNER_DEFAULT" "Manual override selected $HOST_RUNNER_NAME (with $CLOUD_RUNNER_DEFAULT failover)"
  exit 0
fi

api_url="https://api.github.com/repos/$ORCHESTRATOR_REPO/actions/runners"
if ! response="$(curl -fsS --max-time "$PROBE_TIMEOUT_SECONDS" \
  -H "Accept: application/vnd.github+json" \
  -H "Authorization: Bearer $TOKEN" \
  -H "X-GitHub-Api-Version: 2022-11-28" \
  "$api_url" 2>/dev/null)"; then
  emit "orchestrator" "cloud" "$CLOUD_RUNNER_DEFAULT" "Runner probe timed out or failed (${PROBE_TIMEOUT_SECONDS}s); falling back to $CLOUD_RUNNER_DEFAULT"
  exit 0
fi

runner_state="$(jq -r --arg name "$HOST_RUNNER_NAME" '
  (.runners // [])
  | map(select(.name == $name or ((.labels // []) | any(.name == $name))))
  | first
  | if . == null then "missing"
    elif .status == "online" and (.busy | not) then "ready"
    elif .status == "online" and .busy then "busy"
    else "offline"
    end
' <<<"$response" 2>/dev/null || echo "parse_error")"

case "$runner_state" in
  ready)
    emit "orchestrator" "host" "$CLOUD_RUNNER_DEFAULT" "$HOST_RUNNER_NAME is online and idle (0s queue, $CLOUD_RUNNER_DEFAULT failover armed)"
    ;;
  busy)
    emit "orchestrator" "host" "$CLOUD_RUNNER_DEFAULT" "$HOST_RUNNER_NAME is online and busy; queueing on host ($CLOUD_RUNNER_DEFAULT failover armed after queue timeout)"
    ;;
  offline)
    emit "orchestrator" "cloud" "$CLOUD_RUNNER_DEFAULT" "$HOST_RUNNER_NAME is offline or asleep; routing directly to $CLOUD_RUNNER_DEFAULT"
    ;;
  missing)
    emit "orchestrator" "cloud" "$CLOUD_RUNNER_DEFAULT" "$HOST_RUNNER_NAME is not registered on $ORCHESTRATOR_REPO; routing directly to $CLOUD_RUNNER_DEFAULT"
    ;;
  *)
    emit "orchestrator" "cloud" "$CLOUD_RUNNER_DEFAULT" "Could not parse runner status from $ORCHESTRATOR_REPO; routing directly to $CLOUD_RUNNER_DEFAULT"
    ;;
esac
