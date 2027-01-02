#!/usr/bin/env bash
# After a host-pass leg (ci/host-pass.yaml): commit what it wrote under
# compat/ on a branch of main as it is now, and name the branch in
# CTRL_OUTPUT for the pipeline to publish and land. Nothing changed,
# nothing to land.
#
#   scripts/host-pass/commit.sh PLUGINS_CHECKOUT
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PLUGINS="${1:?usage: commit.sh PLUGINS_CHECKOUT}"
: "${CTRL_RUN:?CTRL_RUN names the ctrl run}" "${CTRL_OUTPUT:?CTRL_OUTPUT names the output file}"
cd "$ROOT"

scripts/check-compat.sh
if [[ -z "$(git status --porcelain -- compat)" ]]; then
  echo "host-pass: compat/ is unchanged"
  exit 0
fi
plugins_rev=$(git -C "$PLUGINS" rev-parse HEAD)
branch="compat/${plugins_rev:0:12}-${CTRL_RUN:0:8}"
# Only this pipeline writes compat/, so the cells sit on any later main:
# start from main as it is now, so landing fast-forwards.
git stash push -q -- compat
git fetch -q origin main
git switch -q --detach origin/main
git switch -q -c "$branch"
git stash pop -q
# Residual WAV excerpts are ignored repo-wide, but failed cells need them as
# evidence. Force-stage the generated compat tree, including those excerpts.
git add -A -f compat
git -c user.name="ctrl host pass" -c user.email=noreply@anthropic.com commit -q -F - <<MSG
compat: the host pass at stave-plugins ${plugins_rev:0:12}

$(python3 scripts/compat.py summary --root compat)

Recorded by ctrl:run/$CTRL_RUN (ci/host-pass.yaml).
MSG
git log -1 --stat --format='%h %s' | tail -3
# The run names the cells it recorded, for the threads step.
printf 'branch=%s\nland=yes\nrun=ctrl:run/%s\n' "$branch" "$CTRL_RUN" >> "$CTRL_OUTPUT"
