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
#
# Its downloads come from PyPI and raw.githubusercontent.com, which a gate
# built from a ci/land.yaml that does not declare them is refused
# (land-41e04edd, m-01a2d45b). That gate leaves out Splinter and the
# conformance crate, which needs it, rather than fail every landing; once
# main's ci/land.yaml declares the hosts, the probe passes and prepare.sh
# has to succeed again.
exclude=()
if [[ -x scripts/prepare.sh ]]; then
  if curl -sSfI --max-time 20 -o /dev/null https://pypi.org/simple/; then
    RUNNER_TEMP="$(dirname "${CI_TOOLS:?CI_TOOLS names the tool directory}")/stave-plugins-prepare" scripts/prepare.sh
  else
    echo "::warning::pypi.org is refused: linting stave-plugins without stave-splinter-vst3 and stave-plugins-conformance (scripts/prepare.sh needs PyPI)"
    exclude=(--exclude stave-splinter-vst3 --exclude stave-plugins-conformance)
  fi
fi
scripts/link-framework.sh "$ROOT"
cargo clippy --workspace "${exclude[@]}" --all-targets -- -D warnings
