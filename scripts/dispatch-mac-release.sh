#!/usr/bin/env bash
# Dispatch a macOS or iOS release build to private sikemux/sikemux-release,
# hand off the planned version/notes via an ephemeral draft release, wait for
# completion (cancelling and retrying on cloud if the own Mac runner stalls in
# queue >180s), and download final desktop artifacts when --kind desktop.
set -euo pipefail

ORCHESTRATOR_REPO="${ORCHESTRATOR_REPO:-sikemux/sikemux-release}"
HOST_QUEUE_TIMEOUT_SECONDS="${HOST_QUEUE_TIMEOUT_SECONDS:-180}"
POLL_INTERVAL_SECONDS="${POLL_INTERVAL_SECONDS:-10}"

KIND=""
SOURCE_SHA=""
VERSION=""
CHANNEL=""
BUILD_NUM=""
SHORT_COMMIT=""
BUILD_MODE="host"
CLOUD_RUNNER="blacksmith-6vcpu-macos-26"
PLAN_TAR=""
OUT_DIR=""

while (($# > 0)); do
  case "$1" in
    --kind) KIND="$2"; shift 2 ;;
    --sha) SOURCE_SHA="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --channel) CHANNEL="$2"; shift 2 ;;
    --build) BUILD_NUM="$2"; shift 2 ;;
    --commit) SHORT_COMMIT="$2"; shift 2 ;;
    --build-mode) BUILD_MODE="$2"; shift 2 ;;
    --cloud-runner) CLOUD_RUNNER="$2"; shift 2 ;;
    --plan-tar) PLAN_TAR="$2"; shift 2 ;;
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    *) echo "::error::Unknown option: $1" >&2; exit 2 ;;
  esac
done

[[ -n "${GH_TOKEN:-}" ]] || { echo "::error::GH_TOKEN (RELEASE_ORCHESTRATOR_TOKEN) is required" >&2; exit 1; }
[[ "$KIND" == "desktop" || "$KIND" == "ios" ]] || { echo "::error::--kind must be desktop or ios" >&2; exit 2; }
[[ -n "$SOURCE_SHA" && -n "$VERSION" && -f "$PLAN_TAR" ]] || { echo "::error::--sha, --version, and --plan-tar are required" >&2; exit 2; }

if [[ "$KIND" == "desktop" ]]; then
  [[ "$CHANNEL" == "nightly" || "$CHANNEL" == "stable" ]] || { echo "::error::--channel must be nightly or stable for desktop" >&2; exit 2; }
  [[ -n "$OUT_DIR" ]] || { echo "::error::--out-dir is required for desktop" >&2; exit 2; }
  WORKFLOW_FILE="release-mac.yml"
  PLAN_ASSET_NAME="release-plan.tar"
else
  [[ -n "$BUILD_NUM" && -n "$SHORT_COMMIT" ]] || { echo "::error::--build and --commit are required for ios" >&2; exit 2; }
  WORKFLOW_FILE="release-ios.yml"
  PLAN_ASSET_NAME="phone-plan.tar"
fi

CORRELATION_ID="${KIND}-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$(date -u +%s)-$RANDOM"
HANDOFF_TAG="handoff-${CORRELATION_ID}"
HANDOFF_RELEASE_ID=""

cleanup() {
  if [[ -n "$HANDOFF_RELEASE_ID" ]]; then
    gh api --silent -X DELETE "repos/$ORCHESTRATOR_REPO/releases/$HANDOFF_RELEASE_ID" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

echo "Creating ephemeral draft handoff release $HANDOFF_TAG on $ORCHESTRATOR_REPO"
release_json="$(gh api -X POST "repos/$ORCHESTRATOR_REPO/releases" \
  -f "tag_name=$HANDOFF_TAG" \
  -f "target_commitish=main" \
  -f "name=Handoff $CORRELATION_ID" \
  -f "body=Ephemeral release plan handoff for $KIND $VERSION ($SOURCE_SHA)" \
  -F "draft=true" \
  -F "prerelease=true")"
HANDOFF_RELEASE_ID="$(jq -r '.id' <<<"$release_json")"
upload_url="$(jq -r '.upload_url' <<<"$release_json" | sed 's/{?name,label}$//')"
[[ -n "$HANDOFF_RELEASE_ID" && "$HANDOFF_RELEASE_ID" != "null" ]] || {
  echo "::error::Failed to create ephemeral handoff release on $ORCHESTRATOR_REPO" >&2
  exit 1
}

curl -fsS -X POST \
  -H "Authorization: Bearer $GH_TOKEN" \
  -H "Accept: application/vnd.github+json" \
  -H "Content-Type: application/x-tar" \
  --data-binary "@$PLAN_TAR" \
  "${upload_url}?name=${PLAN_ASSET_NAME}" >/dev/null

PREV_RUN_ID=""

dispatch_and_wait() {
  local mode="$1"
  local dispatch_args=(
    workflow run "$WORKFLOW_FILE"
    -R "$ORCHESTRATOR_REPO"
    --ref main
    -f "source_sha=$SOURCE_SHA"
    -f "version=$VERSION"
    -f "correlation_id=$CORRELATION_ID"
    -f "build_mode=$mode"
    -f "cloud_runner=$CLOUD_RUNNER"
  )
  if [[ "$KIND" == "desktop" ]]; then
    dispatch_args+=(-f "channel=$CHANNEL")
  else
    dispatch_args+=(-f "build=$BUILD_NUM" -f "commit=$SHORT_COMMIT")
  fi

  echo "Dispatching $ORCHESTRATOR_REPO/$WORKFLOW_FILE (mode=$mode, cloud_runner=$CLOUD_RUNNER, correlation=$CORRELATION_ID)"
  gh "${dispatch_args[@]}"

  local run_id=""
  local run_url=""
  for _ in $(seq 1 30); do
    sleep 3
    local row
    row="$(gh api "repos/$ORCHESTRATOR_REPO/actions/workflows/$WORKFLOW_FILE/runs?event=workflow_dispatch&per_page=20" \
      | jq -r --arg cid "($CORRELATION_ID)" --arg prev "$PREV_RUN_ID" '
        [.workflow_runs[] | select((.display_title | contains($cid)) and ((.id | tostring) != $prev))]
        | sort_by(.created_at) | last
        | if . == null then "" else "\(.id)|\(.html_url)" end
      ')"
    if [[ -n "$row" ]]; then
      IFS='|' read -r run_id run_url <<<"$row"
      break
    fi
  done

  if [[ -z "$run_id" ]]; then
    echo "::error::Could not locate dispatched workflow run for correlation $CORRELATION_ID" >&2
    return 1
  fi
  PREV_RUN_ID="$run_id"
  echo "Tracking orchestrator run $run_id: $run_url"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    echo "- Orchestrator run ($mode): [$ORCHESTRATOR_REPO #$run_id]($run_url)" >>"$GITHUB_STEP_SUMMARY"
  fi

  local host_queued_since=""
  while :; do
    local state_row run_status run_conclusion
    state_row="$(gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id" \
      --jq '"\(.status // "")|\(.conclusion // "")"')"
    IFS='|' read -r run_status run_conclusion <<<"$state_row"

    if [[ "$run_status" == "completed" ]]; then
      echo "Orchestrator run $run_id finished: conclusion=$run_conclusion ($run_url)"
      gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id/jobs?per_page=50" \
        --jq '.jobs[] | "  - \(.name): \(.status) / \(.conclusion // "running") (runner: \(.runner_name // "none"))"' || true
      if [[ "$run_conclusion" != "success" ]]; then
        return 1
      fi
      if [[ "$KIND" == "desktop" ]]; then
        mkdir -p "$OUT_DIR"
        for artifact in "sikemux-${VERSION}" "mac-symbols-core" "mac-symbols-app" "mac-symbols-notch"; do
          echo "Downloading artifact $artifact from $ORCHESTRATOR_REPO run $run_id"
          gh run download "$run_id" -R "$ORCHESTRATOR_REPO" -n "$artifact" -D "$OUT_DIR/$artifact"
        done
      fi
      return 0
    fi

    if [[ "$mode" == "host" ]]; then
      local queued_host_job
      queued_host_job="$(gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id/jobs?per_page=50" \
        --jq '[.jobs[] | select((.name | endswith("(own Mac)")) and .status == "queued")] | first | .name // ""' 2>/dev/null || true)"
      if [[ -n "$queued_host_job" ]]; then
        local now
        now="$(date +%s)"
        if [[ -z "$host_queued_since" ]]; then
          host_queued_since="$now"
        elif (( now - host_queued_since >= HOST_QUEUE_TIMEOUT_SECONDS )); then
          echo "::warning::Job '$queued_host_job' stayed queued on sikemux-mac-host for ${HOST_QUEUE_TIMEOUT_SECONDS}s; cancelling run $run_id and failing over to $CLOUD_RUNNER"
          gh run cancel "$run_id" -R "$ORCHESTRATOR_REPO" || true
          return 42
        fi
      else
        host_queued_since=""
      fi
    fi

    sleep "$POLL_INTERVAL_SECONDS"
  done
}

rc=0
dispatch_and_wait "$BUILD_MODE" || rc=$?
if [[ "$rc" -eq 42 && "$BUILD_MODE" == "host" ]]; then
  echo "Retrying orchestrator workflow directly on $CLOUD_RUNNER (build_mode=cloud)"
  dispatch_and_wait "cloud"
else
  exit "$rc"
fi
