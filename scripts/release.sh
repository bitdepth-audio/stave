#!/usr/bin/env bash
# Cut a framework release that stave-plugins (and anyone else) can pin.
# main is protected (merge queue only), so a release is two steps:
#
#   scripts/release.sh prepare 0.6.0   # a pull request with the version bump
#   scripts/release.sh tag 0.6.0       # once it has merged: tag it, publish
#
# prepare: from a clean, current main, with the release notes
# releases/v<version>.md written. Sets [workspace.package] version (every
# crate inherits it), refreshes Cargo.lock, marks the notes released,
# checks the version against the API change (scripts/semver-checks.sh)
# and the tree for local values (scripts/check-local-leaks.sh), commits
# "Release v<version>" on the branch prepare/v<version>, pushes it and
# opens the pull request. Its CI runs every gate; the merge queue lands it.
#
# tag: on main once that commit has merged. Checks that origin/main's
# workspace version is <version>, makes the annotated tag v<version> on
# it, pushes the tag to every configured remote and publishes the GitHub
# release from the notes. Then, in stave-plugins:
# scripts/bump-framework.sh v<version>.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
STEP="${1:?usage: $0 prepare|tag <version, e.g. 0.6.0>}"
VERSION="${2:?usage: $0 prepare|tag <version, e.g. 0.6.0>}"
TAG="v${VERSION}"
NOTES="releases/${TAG}.md"

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must be MAJOR.MINOR.PATCH" >&2; exit 1; }
[[ -z "$(git status --porcelain)" ]] || { echo "working tree is not clean" >&2; exit 1; }
git fetch -q origin main --tags
git rev-parse -q --verify "refs/tags/${TAG}" >/dev/null && { echo "${TAG} already exists" >&2; exit 1; }

workspace_version() { # rev -> the [workspace.package] version at it
  git show "$1:Cargo.toml" | sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([0-9.]*\)".*/\1/p'
}

case "$STEP" in
  prepare)
    [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] \
      || { echo "prepare from origin/main (check out its newest commit)" >&2; exit 1; }
    [[ -s "$NOTES" ]] || { echo "write ${NOTES} first: a title line, then what changed (the docs changelog and the GitHub release show it)" >&2; exit 1; }
    git switch -q -c "prepare/${TAG}"
    python3 - "$VERSION" "$NOTES" <<'PY'
import re, sys
version, notes = sys.argv[1], sys.argv[2]
s = open("Cargo.toml").read()
s, n = re.subn(r'(?m)^(\[workspace\.package\]\n(?:.*\n)*?version = )"[^"]+"', r'\1"%s"' % version, s, count=1)
assert n == 1, "no version in [workspace.package]"
open("Cargo.toml", "w").write(s)
lines = open(notes).read().split("\n")
lines[0] = lines[0].replace(" (unreleased)", "")
open(notes, "w").write("\n".join(lines))
PY
    cargo update --workspace
    # The version must allow the API change since the last release.
    bash scripts/semver-checks.sh "$(git describe --tags --abbrev=0 --match 'v*')"
    # No value from this machine's configuration goes out with the tag.
    bash scripts/check-local-leaks.sh
    git commit -qam "Release ${TAG}"
    git push -u origin "prepare/${TAG}"
    gh pr create --base main --head "prepare/${TAG}" --title "Release ${TAG}" \
      --body "The version bump for ${TAG} (\`scripts/release.sh prepare ${VERSION}\`). Once it has merged: \`scripts/release.sh tag ${VERSION}\`."
    echo "prepared ${TAG}; once its pull request has merged: scripts/release.sh tag ${VERSION}"
    ;;
  tag)
    [[ "$(workspace_version origin/main)" == "$VERSION" ]] \
      || { echo "origin/main is version $(workspace_version origin/main), not ${VERSION}: merge the prepare pull request first" >&2; exit 1; }
    commit="$(git rev-parse origin/main)"
    git tag -a "$TAG" "$commit" -m "stave ${VERSION}"
    for remote in $(git remote); do
      git push "$remote" "$TAG" || echo "push to $remote failed"
    done
    gh release create "$TAG" --verify-tag --title "stave ${VERSION}" --notes-file <(git show "origin/main:${NOTES}" | tail -n +2) \
      || echo "GitHub release for ${TAG} not created" >&2
    echo "released ${TAG} at ${commit}; next, in stave-plugins: scripts/bump-framework.sh ${TAG}"
    ;;
  *) echo "usage: $0 prepare|tag <version>" >&2; exit 2 ;;
esac
