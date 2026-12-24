#!/usr/bin/env bash
# Works out, from GitHub and Sentry, whether a stable candidate is ready to ship, and writes the
# evidence on the run's page. Sets ready=true when it is, leaves it unset while the candidate is
# still soaking, and exits 1 when something is wrong with it, so it never ships.
#   SENTRY_READ_TOKEN=… scripts/ship-gate.sh <version> [minutes on staff] [most Macs]
set -euo pipefail

cd "$(dirname "$0")/.."
VERSION="${1:?usage: $0 <version> [minutes on staff] [most Macs]}"
MINUTES="${2:-30}"
MACS="${3:-2}"
SUMMARY="${GITHUB_STEP_SUMMARY:-/dev/stdout}"
OUTPUT="${GITHUB_OUTPUT:-/dev/null}"
[[ -n "${SENTRY_READ_TOKEN:-}" ]] || { echo "SENTRY_READ_TOKEN is not set" >&2; exit 1; }
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "v$VERSION is not a stable version" >&2; exit 1; }

problems=()
waiting=()
release="$(gh release view "v$VERSION" --json isPrerelease,name,publishedAt)"
[[ "$(jq -r .isPrerelease <<<"$release")" == true ]] || problems+=("v$VERSION is not a waiting candidate: it has shipped already")
[[ "$(jq -r .name <<<"$release")" != *"(pulled)" ]] || problems+=("v$VERSION was pulled")
staff="$(gh release download staff -p latest.json -O - 2>/dev/null | jq -r .version || true)"
[[ "$staff" == "$VERSION" ]] || problems+=("the staff feed serves ${staff:+v$staff}${staff:-nothing}, not the candidate")
published="$(jq -r .publishedAt <<<"$release")"
published_epoch="$(jq -r '.publishedAt | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601' <<<"$release")"
minutes=$((($(date +%s) - published_epoch) / 60))

run="$(gh run list --workflow release.yml --event push --branch "v$VERSION" --limit 1 --json databaseId,conclusion,url --jq '.[0]')"
[[ "$(jq -r .conclusion <<<"$run")" == success ]] || problems+=("its Release run did not pass")
echo "release_run=$(jq -r .databaseId <<<"$run")" >>"$OUTPUT"

# Counts events in Sentry: the version's own crashes, and the report each update to it sends when
# it ends, from whichever build saw it end.
count() {
  local query="$1" resp status body
  if ! resp="$(curl -sS -G -w '\n%{http_code}' -H "Authorization: Bearer $SENTRY_READ_TOKEN" \
    "https://de.sentry.io/api/0/organizations/nodelike/events/" \
    --data-urlencode "dataset=errors" \
    --data-urlencode "field=count()" --data-urlencode "query=$query" \
    --data-urlencode "project=-1" --data-urlencode "statsPeriod=14d")"; then
    echo "Sentry request failed for query ($query)" >&2
    return 1
  fi
  status="${resp##*$'\n'}"
  body="${resp%$'\n'*}"
  if [[ "$status" != 2* ]]; then
    echo "Sentry API returned HTTP $status for query ($query): ${body:0:500}" >&2
    if [[ "$status" == 401 || "$status" == 403 ]]; then
      echo "Check SENTRY_READ_TOKEN (requires event:read and org:read scopes)" >&2
    fi
    return 1
  fi
  jq -er 'if (.data | type) == "array" then (.data[0]["count()"] // 0) else error("missing data array") end' <<<"$body" || {
    echo "Sentry API returned unexpected body for query ($query): ${body:0:500}" >&2
    return 1
  }
}
crashes="$(count "release:sikemux@$VERSION !logger:update")"
failed="$(count "logger:update tags[update.to]:$VERSION tags[update.result]:failed")"
rolled_back="$(count "logger:update tags[update.to]:$VERSION tags[update.result]:\"rolled back\"")"
updated="$(count "logger:update tags[update.to]:$VERSION tags[update.result]:done")"
macs="$(count "logger:update tags[update.to]:$VERSION tags[update.result]:done tags[update.platform]:darwin*")"
((crashes == 0)) || problems+=("$crashes crash reports from v$VERSION")
((failed == 0)) || problems+=("$failed updates to it failed")
((rolled_back == 0)) || problems+=("$rolled_back machines went back from it")

# Shrink candidate soak to 10 min + 1 Mac when the promoted nightly already soaked >=30 min on staff cleanly.
fast_track_note=""
if git rev-parse -q --verify "refs/tags/v$VERSION^{commit}" >/dev/null 2>&1; then
  tag_commit="$(git rev-parse "refs/tags/v$VERSION^{commit}")"
  parent_commit="$(git rev-parse "${tag_commit}^" 2>/dev/null || true)"
  if [[ -n "$parent_commit" ]]; then
    diff_files="$(git diff --name-only "$parent_commit" "$tag_commit")"
    only_allowed=true
    [[ -n "$diff_files" ]] || only_allowed=false
    while IFS= read -r file; do
      [[ -z "$file" ]] && continue
      case "$file" in
        package.json | Cargo.toml | Cargo.lock | RELEASE_NOTES.md) ;;
        *) only_allowed=false; break ;;
      esac
    done <<<"$diff_files"
    if [[ "$only_allowed" == true ]]; then
      candidate_src=""
      if p2="$(git rev-parse "${parent_commit}^2" 2>/dev/null)"; then
        if [[ "$(git rev-parse "${parent_commit}^{tree}")" == "$(git rev-parse "${p2}^{tree}")" ]]; then
          candidate_src="$p2"
        fi
      else
        candidate_src="$parent_commit"
      fi
      if [[ -n "$candidate_src" ]]; then
        nightly_tag="$(git tag --points-at "$candidate_src" 'v*-nightly.*' --sort=-v:refname | head -n 1 || true)"
        if [[ -n "$nightly_tag" ]]; then
          nightly_ver="${nightly_tag#v}"
          nightly_rel="$(gh release view "$nightly_tag" --json name,publishedAt 2>/dev/null || true)"
          if [[ -n "$nightly_rel" && "$(jq -r .name <<<"$nightly_rel")" != *"(pulled)" ]]; then
            nightly_epoch="$(jq -r '.publishedAt | sub("\\.[0-9]+Z$"; "Z") | fromdateiso8601' <<<"$nightly_rel")"
            soak_min=$(((published_epoch - nightly_epoch) / 60))
            if ((soak_min >= 30)); then
              n_crashes="$(count "release:sikemux@$nightly_ver !logger:update")"
              n_failed="$(count "logger:update tags[update.to]:$nightly_ver tags[update.result]:failed")"
              n_rolled_back="$(count "logger:update tags[update.to]:$nightly_ver tags[update.result]:\"rolled back\"")"
              n_staff_macs="$(count "logger:update tags[update.to]:$nightly_ver tags[update.result]:done tags[update.channel]:staff tags[update.platform]:darwin*")"
              if ((n_crashes == 0 && n_failed == 0 && n_rolled_back == 0 && n_staff_macs >= 1)); then
                ((MINUTES <= 10)) || MINUTES=10
                ((MACS <= 1)) || MACS=1
                fast_track_note="Promoted from v$nightly_ver (${soak_min} min on staff, $n_staff_macs Macs, 0 crashes/rollbacks) -> ${MINUTES} min + ${MACS} Mac smoke check"
              fi
            fi
          fi
        fi
      fi
    fi
  fi
fi

((minutes >= MINUTES)) || waiting+=("the candidate has been on staff for $minutes min, under $MINUTES")

# Waits for no more Macs than follow the staff feed: the most that took any of the last nightlies it served.
staff_macs=0
for nightly in $(gh release list --limit 40 --json tagName,name,publishedAt \
  --jq ".[] | select((.tagName | test(\"-nightly\\\\.\")) and (.name | endswith(\"(pulled)\") | not) and .publishedAt < \"$published\") | .tagName[1:]" | head -5); do
  took="$(count "logger:update tags[update.to]:$nightly tags[update.result]:done tags[update.channel]:staff tags[update.platform]:darwin*")"
  ((took <= staff_macs)) || staff_macs=$took
done
needed=$((staff_macs < MACS ? staff_macs : MACS))
((needed >= 1)) || needed=1
((macs >= needed)) || waiting+=("$macs Macs updated to it, under $needed")

headline="Ship v$VERSION · $minutes min on staff · $crashes crashes · $failed failed updates"
{
  echo "## $headline"
  echo
  echo "| | |"
  echo "|-|-|"
  echo "| Soak | $minutes min on the staff feed, $updated machines updated to it, $macs of them Macs, of the $needed it waits for ($staff_macs took the last nightlies on staff) |"
  [[ -z "$fast_track_note" ]] || echo "| Fast-track | $fast_track_note |"
  echo "| Updates | $updated done, $failed failed, $rolled_back went back |"
  echo "| Crashes | $crashes from v$VERSION |"
  echo "| Rehearsal | $(jq -r .url <<<"$run"): the last stable updated itself to these files |"
  echo
  echo "### What's New"
  echo
  gh release view "v$VERSION" --json body --jq .body
} >>"$SUMMARY"

if ((${#problems[@]})); then
  printf 'Not ready: %s\n' "${problems[@]}" | tee -a "$SUMMARY" >&2
  exit 1
fi
if ((${#waiting[@]})); then
  printf 'Still soaking: %s\n' "${waiting[@]}" | tee -a "$SUMMARY"
  exit 0
fi
echo "ready=true" >>"$OUTPUT"
echo "v$VERSION is ready to ship"
