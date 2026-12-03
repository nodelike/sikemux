#!/usr/bin/env bash
# Exits 0 if a workflow run attempt failed solely from unacquired runners (including
# jobs that cascaded from one), 1 if any real failure happened, and 2 on API/usage error.
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "Usage: $0 <run_id> <attempt> <workflow_path> <workflow_sha>" >&2
  exit 2
fi

run_id="$1"
attempt="$2"
wf_path="$3"
wf_sha="$4"
repo="${GH_REPO:-${GITHUB_REPOSITORY:-}}"
[[ -n "$repo" ]] || { echo "GH_REPO or GITHUB_REPOSITORY is required" >&2; exit 2; }

jobs_json="$(gh api --paginate "repos/$repo/actions/runs/$run_id/attempts/$attempt/jobs?per_page=100" --jq '.jobs[]' | jq -s '.')" || exit 2
bad_rows="$(jq -r '.[] | select(.conclusion != "success" and .conclusion != "skipped") |
  "\(.id)\t\(.conclusion // "null")\t\(if (.runner_name // "") == "" then "none" else "assigned" end)\t\(.steps | length)\t\(.name)"' <<<"$jobs_json")" || exit 2
[[ -n "$bad_rows" ]] || exit 1

dropped_names=()
rem_names=()
rem_anns=()
while IFS=$'\t' read -r id conclusion runner steps name; do
  anns="$(gh api "repos/$repo/check-runs/$id/annotations?per_page=100" --jq '.[].message')" || exit 2
  if grep -Fq "The job was not acquired by Runner" <<<"$anns" ||
    [[ "$conclusion" == cancelled && "$runner" == none && "$steps" == 0 ]]; then
    dropped_names+=("$name")
  else
    rem_names+=("$name")
    rem_anns+=("$anns")
  fi
done <<<"$bad_rows"

(( ${#dropped_names[@]} > 0 )) || exit 1
(( ${#rem_names[@]} > 0 )) || exit 0

# Skipped jobs whose needs chain leads to a dropped job explain waiters on them too.
wf_yaml="$(gh api -H "Accept: application/vnd.github.raw+json" "repos/$repo/contents/$wf_path?ref=$wf_sha")" || exit 2
skipped_by_drop=()
while IFS= read -r skipped_line; do
  [[ -n "$skipped_line" ]] && skipped_by_drop+=("$skipped_line")
done < <(
  JOBS_JSON="$jobs_json" DROPPED_NAMES="$(printf '%s\n' "${dropped_names[@]}")" \
    ruby -ryaml -rjson -e '
      wf = YAML.safe_load(STDIN.read, aliases: true)
      jobs = JSON.parse(ENV.fetch("JOBS_JSON"))
      dropped = ENV.fetch("DROPPED_NAMES").split("\n").reject(&:empty?)
      patterns = (wf["jobs"] || {}).each_with_object({}) do |(id, j), h|
        tmpl = (j["name"] || id).to_s
        re = /\A#{tmpl.split(/\$\{\{.*?\}\}/, -1).map { |s| Regexp.escape(s) }.join(".*")}\z/
        h[id.to_s] = [re, tmpl, Array(j["needs"]).map(&:to_s)]
      end
      id_of = ->(name) do
        patterns.each { |id, (re, tmpl, _)| return id if re.match?(name) || id == name || name.start_with?("#{tmpl} / ") }
        nil
      end
      blocked = dropped.filter_map(&id_of).uniq
      skipped = jobs.select { |j| j["conclusion"] == "skipped" }.map { |j| j["name"] }
      out = []
      loop do
        added = false
        skipped.each do |name|
          next if out.include?(name)
          id = id_of.call(name)
          next unless id && !(patterns[id][2] & blocked).empty?
          out << name
          blocked << id unless blocked.include?(id)
          added = true
        end
        break unless added
      end
      puts out
    ' <<<"$wf_yaml"
)

for i in "${!rem_names[@]}"; do
  explained=0
  for dropped in "${dropped_names[@]}"; do
    if grep -Fq "${dropped} ended with cancelled, so " <<<"${rem_anns[$i]}" ||
      [[ "${rem_names[$i]}" == "Rust formatting, lint, and tests" && "$dropped" == "Rust lint" ]]; then
      explained=1
      break
    fi
  done
  if (( !explained )); then
    for skipped in ${skipped_by_drop[@]+"${skipped_by_drop[@]}"}; do
      if grep -Fq "${skipped} ended with skipped, so " <<<"${rem_anns[$i]}"; then
        explained=1
        break
      fi
    done
  fi
  (( explained )) || exit 1
done
