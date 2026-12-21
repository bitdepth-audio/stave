#!/usr/bin/env bash
# Whether the checked-out commit can still land: `land` only fast-forwards
# main, so a commit that does not descend from the repository's main fails
# there, after the whole gate, and ctrl queues it again with the same commit
# (the land queue stalled behind two of those, 2026-12-21). ci/land.yaml
# runs this before anything is built.
#
#   scripts/check-fast-forward.sh [checkout]    # default: this directory
#
# Main comes fresh from origin. When the fetch fails it is the checkout's
# origin/main, and with neither it passes: `land` still refuses a push that
# is not a fast-forward.
set -euo pipefail
repo="${1:-.}"
G() { git -C "$repo" "$@"; }

G fetch --quiet --no-tags origin +refs/heads/main:refs/remotes/origin/main 2> /dev/null ||
  echo "check-fast-forward: could not fetch origin's main; using the checkout's" >&2
if ! main="$(G rev-parse -q --verify refs/remotes/origin/main)"; then
  echo "check-fast-forward: no origin/main to compare with; land decides" >&2
  exit 0
fi
head="$(G rev-parse HEAD)"
if G merge-base --is-ancestor "$main" "$head"; then
  echo "${head:0:8} fast-forwards main (${main:0:8})"
  exit 0
fi
echo "check-fast-forward: ${head:0:8} is not a fast-forward of main (${main:0:8}), so land would refuse it: rebase onto main and land the new commit" >&2
exit 1
