#!/usr/bin/env bash
# Invoked by Sikemux's board trigger ("A scheduled run on main went red") and the ci-fan skill.
# Prints each scheduled workflow's newest failed run on main, so the watcher fires once per new red.
# When GitHub can't be reached or takes over 20s it prints the last answer, so an outage doesn't look like a change.
set -euo pipefail

last="${TMPDIR:-/tmp}/sikemux-ci-fan-last"
if out=$(perl -e 'alarm shift; exec @ARGV' 20 gh run list --repo nodelike/sikemux --branch main --event schedule --status failure \
  --limit 100 --json workflowName,headSha,databaseId \
  --jq 'group_by(.workflowName)[] | max_by(.databaseId)
    | "\(.workflowName) \(.headSha[0:12]) run \(.databaseId)"' 2>/dev/null); then
  printf '%s\n' "$out" | tee "$last"
else
  cat "$last" 2>/dev/null || true
fi
