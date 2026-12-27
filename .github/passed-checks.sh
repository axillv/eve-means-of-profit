#!/usr/bin/env bash
# Says whether the Checks workflow already passed for exactly this commit on main.
# Exit 0 only when every such run finished and passed, on all three systems. Anything else, also an
# answer that cannot be read, is a no: the caller then runs the checks itself.
# Usage: passed-checks.sh <full commit id>. Needs GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail

no() {
  echo "Not passed before: $1"
  exit 1
}

commit="${1:-}"
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || no "\"$commit\" is not a full commit id"
repo="repos/$GITHUB_REPOSITORY"

answer=$(gh api "$repo/actions/workflows/checks.yml/runs?head_sha=$commit&branch=main&event=push&per_page=100") ||
  no "the runs cannot be read"
# The filters of the address are checked again here, so a wrong answer is never taken for a pass.
runs=$(jq -r --arg commit "$commit" '
  .workflow_runs[]
  | select(.head_sha == $commit and .head_branch == "main" and .event == "push"
      and .path == ".github/workflows/checks.yml")
  | "\(.id) \(.status) \(.conclusion)"' <<<"$answer") || no "the runs cannot be read"
[ -n "$runs" ] || no "there is no Checks run on main for $commit"

while read -r id status conclusion; do
  [ "$status $conclusion" = "completed success" ] ||
    no "run $id for $commit is $status, with the result $conclusion"
  jobs=$(gh api "$repo/actions/runs/$id/jobs?per_page=100") || no "the jobs of run $id cannot be read"
  passed=$(jq -r '.jobs[] | select(.conclusion == "success") | .name' <<<"$jobs") ||
    no "the jobs of run $id cannot be read"
  for system in ubuntu-24.04 windows-latest macos-latest; do
    grep -Fxq -- "Checks ($system)" <<<"$passed" || no "run $id did not pass on $system"
  done
done <<<"$runs"

echo "The checks already passed on main for $commit."
