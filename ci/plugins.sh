#!/usr/bin/env bash
# ci.yml's `plugins` job for ci/land.yaml: do the plugins in
# bitdepth-audio/stave-plugins still build and lint against this checkout?
# The stave-plugins branch is scripts/plugins-ref.sh's choice from the
# commit's message (a `plugins-branch:` line) and the release being
# prepared, else main; a landing has no pull request, so the rule that
# matches a pull request's branch name never applies. The clone is made
# fresh in a temporary directory and removed afterwards.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git log -1 --format=%B > "$work/change.txt"
choice="$(scripts/plugins-ref.sh --text "$work/change.txt")"
echo "$choice"
ref="$(sed -n 's/^PLUGINS_REF=//p' <<<"$choice")"

git clone -q --depth 1 --branch "$ref" https://github.com/bitdepth-audio/stave-plugins.git "$work/stave-plugins"
cd "$work/stave-plugins"
echo "stave-plugins $(git rev-parse HEAD) ($ref)"
# What the plugins need before cargo that is not in git (today Splinter's
# one-shots, rebuilt from sha256-pinned sources): stave-plugins owns the list
# in scripts/prepare.sh, as ci.yml's job ran it. Its downloads live in the
# instance's cache beside the tools, so a warm instance fetches nothing.
if [[ -x scripts/prepare.sh ]]; then
  RUNNER_TEMP="$(dirname "${CI_TOOLS:?CI_TOOLS names the tool directory}")/stave-plugins-prepare" scripts/prepare.sh
fi
scripts/link-framework.sh "$ROOT"
cargo clippy --workspace --all-targets -- -D warnings
