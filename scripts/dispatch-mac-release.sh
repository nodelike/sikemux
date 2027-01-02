#!/usr/bin/env bash
# Dispatch a macOS desktop release, macOS release checks, or iOS release build to
# private sikemux/sikemux-release, hand off the planned version/notes via an ephemeral
# draft release when needed, wait for completion (cancelling and retrying on cloud if
# the own Mac runner stalls in queue >1500s or goes offline/missing while queued), and
# download final desktop artifacts when --kind desktop.
set -euo pipefail

ORCHESTRATOR_REPO="${ORCHESTRATOR_REPO:-sikemux/sikemux-release}"
HOST_RUNNER_NAME="${HOST_RUNNER_NAME:-sikemux-mac-host}"
HOST_QUEUE_TIMEOUT_SECONDS="${HOST_QUEUE_TIMEOUT_SECONDS:-1500}"
HOST_PROBE_INTERVAL_SECONDS="${HOST_PROBE_INTERVAL_SECONDS:-60}"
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
RUN_GPUI="true"
RUN_BACKDROP="true"
RUN_HELPERS="true"
RUN_SIMULATOR="false"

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
    --run-gpui) RUN_GPUI="$2"; shift 2 ;;
    --run-backdrop) RUN_BACKDROP="$2"; shift 2 ;;
    --run-helpers) RUN_HELPERS="$2"; shift 2 ;;
    --run-simulator) RUN_SIMULATOR="$2"; shift 2 ;;
    *) echo "::error::Unknown option: $1" >&2; exit 2 ;;
  esac
done

[[ -n "${GH_TOKEN:-}" ]] || { echo "::error::GH_TOKEN (RELEASE_ORCHESTRATOR_TOKEN) is required" >&2; exit 1; }
[[ "$KIND" == "desktop" || "$KIND" == "ios" || "$KIND" == "checks" ]] || { echo "::error::--kind must be desktop, ios, or checks" >&2; exit 2; }
[[ -n "$SOURCE_SHA" ]] || { echo "::error::--sha is required" >&2; exit 2; }

if [[ "$KIND" == "desktop" ]]; then
  [[ -n "$VERSION" && -f "$PLAN_TAR" ]] || { echo "::error::--version and --plan-tar are required for desktop" >&2; exit 2; }
  [[ "$CHANNEL" == "nightly" || "$CHANNEL" == "stable" ]] || { echo "::error::--channel must be nightly or stable for desktop" >&2; exit 2; }
  [[ -n "$OUT_DIR" ]] || { echo "::error::--out-dir is required for desktop" >&2; exit 2; }
  WORKFLOW_FILE="release-mac.yml"
  PLAN_ASSET_NAME="release-plan.tar"
elif [[ "$KIND" == "ios" ]]; then
  [[ -n "$VERSION" && -f "$PLAN_TAR" ]] || { echo "::error::--version and --plan-tar are required for ios" >&2; exit 2; }
  [[ -n "$BUILD_NUM" && -n "$SHORT_COMMIT" ]] || { echo "::error::--build and --commit are required for ios" >&2; exit 2; }
  WORKFLOW_FILE="release-ios.yml"
  PLAN_ASSET_NAME="phone-plan.tar"
else
  [[ "$CHANNEL" == "nightly" || "$CHANNEL" == "stable" ]] || { echo "::error::--channel must be nightly or stable for checks" >&2; exit 2; }
  if [[ "$CHANNEL" == "stable" && -z "$VERSION" ]]; then
    echo "::error::--version is required for stable checks" >&2
    exit 2
  fi
  for flag_val in "$RUN_GPUI" "$RUN_BACKDROP" "$RUN_HELPERS" "$RUN_SIMULATOR"; do
    [[ "$flag_val" == "true" || "$flag_val" == "false" ]] || {
      echo "::error::check flags must be true or false (got: $flag_val)" >&2
      exit 2
    }
  done
  WORKFLOW_FILE="checks-macos.yml"
  PLAN_ASSET_NAME=""
fi

if [[ "$KIND" == "checks" ]]; then
  CORRELATION_ID="checks-${SOURCE_SHA}-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$(date -u +%s)-$RANDOM"
else
  CORRELATION_ID="${KIND}-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$(date -u +%s)-$RANDOM"
fi
HANDOFF_TAG="handoff-${CORRELATION_ID}"
HANDOFF_RELEASE_ID=""
ACTIVE_RUN_ID=""

cancel_active_run() {
  if [[ -n "$ACTIVE_RUN_ID" ]]; then
    echo "::warning::Interrupted while waiting on $ORCHESTRATOR_REPO run $ACTIVE_RUN_ID; cancelling remote run" >&2
    gh run cancel "$ACTIVE_RUN_ID" -R "$ORCHESTRATOR_REPO" >/dev/null 2>&1 || true
    ACTIVE_RUN_ID=""
  fi
}

cleanup() {
  if [[ -n "$HANDOFF_RELEASE_ID" ]]; then
    gh api --silent -X DELETE "repos/$ORCHESTRATOR_REPO/releases/$HANDOFF_RELEASE_ID" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT
trap 'cancel_active_run; exit 130' INT
trap 'cancel_active_run; exit 143' TERM

if [[ -n "$PLAN_ASSET_NAME" ]]; then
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
fi

PREV_RUN_ID=""

check_host_runner_state() {
  local response
  response="$(gh api "repos/$ORCHESTRATOR_REPO/actions/runners" 2>/dev/null || true)"
  [[ -n "$response" ]] || { echo "unknown"; return 0; }
  jq -r --arg name "$HOST_RUNNER_NAME" '
    if (.runners | type) != "array" then "unknown"
    else
      .runners
      | map(select(.name == $name or ((.labels // []) | any(.name == $name))))
      | first
      | if . == null then "missing"
        elif .status == "online" and (.busy | not) then "ready"
        elif .status == "online" and .busy then "busy"
        else "offline"
        end
    end
  ' <<<"$response" 2>/dev/null || echo "unknown"
}

dispatch_and_wait() {
  local mode="$1"
  local dispatch_args=(
    workflow run "$WORKFLOW_FILE"
    -R "$ORCHESTRATOR_REPO"
    --ref main
    -f "source_sha=$SOURCE_SHA"
    -f "correlation_id=$CORRELATION_ID"
    -f "build_mode=$mode"
    -f "cloud_runner=$CLOUD_RUNNER"
  )
  if [[ -n "$VERSION" ]]; then
    dispatch_args+=(-f "version=$VERSION")
  fi
  if [[ "$KIND" == "desktop" ]]; then
    dispatch_args+=(-f "channel=$CHANNEL")
  elif [[ "$KIND" == "ios" ]]; then
    dispatch_args+=(-f "build=$BUILD_NUM" -f "commit=$SHORT_COMMIT")
  else
    dispatch_args+=(
      -f "channel=$CHANNEL"
      -f "run_gpui=$RUN_GPUI"
      -f "run_backdrop=$RUN_BACKDROP"
      -f "run_helpers=$RUN_HELPERS"
      -f "run_simulator=$RUN_SIMULATOR"
    )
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
  ACTIVE_RUN_ID="$run_id"
  echo "Tracking orchestrator run $run_id: $run_url"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    echo "- Orchestrator run ($mode): [$ORCHESTRATOR_REPO #$run_id]($run_url)" >>"$GITHUB_STEP_SUMMARY"
  fi

  local host_queued_since=""
  local last_host_probe_at=0
  while :; do
    local state_row run_status run_conclusion
    state_row="$(gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id" \
      --jq '"\(.status // "")|\(.conclusion // "")"')"
    IFS='|' read -r run_status run_conclusion <<<"$state_row"

    if [[ "$run_status" == "completed" ]]; then
      ACTIVE_RUN_ID=""
      echo "Orchestrator run $run_id finished: conclusion=$run_conclusion ($run_url)"
      gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id/jobs?per_page=50" \
        --jq '.jobs[] | "  - \(.name): \(.status) / \(.conclusion // "running") (runner: \(.runner_name // "none"))"' || true
      if [[ "$run_conclusion" != "success" ]]; then
        return 1
      fi
      if [[ "$KIND" == "desktop" ]]; then
        mkdir -p "$OUT_DIR"
        local assets_json
        assets_json="$(gh api "repos/$ORCHESTRATOR_REPO/releases/$HANDOFF_RELEASE_ID/assets?per_page=100")"
        local pair asset_name target_dir asset_id tmp_tar ok attempt
        for pair in \
          "out-desktop.tar:sikemux-${VERSION}" \
          "out-mac-symbols-core.tar:mac-symbols-core" \
          "out-mac-symbols-app.tar:mac-symbols-app" \
          "out-mac-symbols-notch.tar:mac-symbols-notch"; do
          asset_name="${pair%%:*}"
          target_dir="${pair#*:}"
          asset_id="$(jq -r --arg name "$asset_name" '[.[] | select(.name == $name) | .id] | first // empty' <<<"$assets_json")"
          if [[ -z "$asset_id" ]]; then
            echo "::error::Expected handoff asset $asset_name not found on release $HANDOFF_TAG ($HANDOFF_RELEASE_ID)" >&2
            return 1
          fi
          echo "Downloading $asset_name into $OUT_DIR/$target_dir from $ORCHESTRATOR_REPO release $HANDOFF_TAG"
          tmp_tar="$(mktemp "${RUNNER_TEMP:-/tmp}/handoff-XXXXXX.tar")"
          ok=0
          for attempt in 1 2 3; do
            if gh api -H "Accept: application/octet-stream" \
              "repos/$ORCHESTRATOR_REPO/releases/assets/$asset_id" >"$tmp_tar" && [[ -s "$tmp_tar" ]]; then
              ok=1
              break
            fi
            echo "::warning::Download of $asset_name failed (attempt $attempt/3); retrying..." >&2
            rm -f "$tmp_tar"
            sleep $((attempt * 3))
          done
          if (( !ok )); then
            echo "::error::Failed to download $asset_name from $ORCHESTRATOR_REPO" >&2
            return 1
          fi
          if tar -tf "$tmp_tar" | grep -qE '(^/|(^|/)\.\.(/|$))'; then
            rm -f "$tmp_tar"
            echo "::error::Refusing unsafe path in $asset_name" >&2
            return 1
          fi
          rm -rf "${OUT_DIR:?}/${target_dir:?}"
          mkdir -p "$OUT_DIR/$target_dir"
          tar -xf "$tmp_tar" -C "$OUT_DIR/$target_dir"
          rm -f "$tmp_tar"
        done
      fi
      return 0
    fi

    if [[ "$mode" == "host" ]]; then
      local jobs_resp queued_host_job
      if jobs_resp="$(gh api "repos/$ORCHESTRATOR_REPO/actions/runs/$run_id/jobs?per_page=50" 2>/dev/null)" \
        && queued_host_job="$(jq -r 'if (.jobs | type) == "array" then ([.jobs[] | select((.name | endswith("(own Mac)")) and .status == "queued")] | first | .name // "") else error("missing jobs array") end' <<<"$jobs_resp" 2>/dev/null)"; then
        if [[ -n "$queued_host_job" ]]; then
          local now
          now="$(date +%s)"
          if [[ -z "$host_queued_since" ]]; then
            host_queued_since="$now"
            last_host_probe_at="$now"
          elif (( now - host_queued_since >= HOST_QUEUE_TIMEOUT_SECONDS )); then
            echo "::warning::Job '$queued_host_job' stayed queued on $HOST_RUNNER_NAME for ${HOST_QUEUE_TIMEOUT_SECONDS}s; cancelling run $run_id and failing over to $CLOUD_RUNNER"
            gh run cancel "$run_id" -R "$ORCHESTRATOR_REPO" || true
            ACTIVE_RUN_ID=""
            return 42
          elif (( now - last_host_probe_at >= HOST_PROBE_INTERVAL_SECONDS )); then
            last_host_probe_at="$now"
            local runner_state
            runner_state="$(check_host_runner_state)"
            if [[ "$runner_state" == "offline" || "$runner_state" == "missing" ]]; then
              echo "::warning::Host runner $HOST_RUNNER_NAME is $runner_state while job '$queued_host_job' is queued; cancelling run $run_id and failing over to $CLOUD_RUNNER"
              gh run cancel "$run_id" -R "$ORCHESTRATOR_REPO" || true
              ACTIVE_RUN_ID=""
              return 42
            fi
          fi
        else
          host_queued_since=""
          last_host_probe_at=0
        fi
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
