#!/usr/bin/env bash
# Refuses to publish the builds of a release run by hand, unless that run was for the existing tag
# of this version, every check and build in it passed, and the version has no release yet.
# Usage: finished-build-check.sh <version> <run id>. Needs GH_TOKEN and GITHUB_REPOSITORY.
set -euo pipefail

refuse() {
  echo "Not published: $1" >&2
  exit 1
}

version="${1:-}"
run="${2:-}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || refuse "the version must look like 0.1.0"
[[ "$run" =~ ^[0-9]+$ ]] || refuse "the run id must be a number"
repo="repos/$GITHUB_REPOSITORY"

commit=$(gh api "$repo/commits/refs/tags/v$version" --jq .sha) ||
  refuse "there is no tag v$version"

# The release workflow itself refuses a tag that does not match crates/app/Cargo.toml.
built=$(gh api "$repo/actions/runs/$run" --jq '"\(.path) \(.event) \(.head_branch) \(.head_sha)"') ||
  refuse "there is no run $run"
[ "$built" = ".github/workflows/release.yml push v$version $commit" ] ||
  refuse "run $run did not build tag v$version at $commit, but: $built"

passed=$(gh api "$repo/actions/runs/$run/jobs?per_page=100" \
  --jq '.jobs[] | select(.conclusion == "success") | .name') ||
  refuse "the jobs of run $run cannot be read"
while IFS= read -r job; do
  grep -Fxq -- "$job" <<<"$passed" || refuse "\"$job\" did not pass in run $run"
done <<'JOBS'
check
system-checks / Checks (ubuntu-24.04)
system-checks / Checks (windows-latest)
system-checks / Checks (macos-latest)
libraries / Licences, sources and security notices
windows
linux
macos
JOBS

releases=$(gh api --paginate "$repo/releases?per_page=100" --jq '.[].tag_name') ||
  refuse "the releases cannot be read"
if grep -Fxq -- "v$version" <<<"$releases"; then
  refuse "v$version already has a release"
fi

echo "Run $run built v$version at $commit, and everything in it passed."
