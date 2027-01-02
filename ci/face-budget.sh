#!/usr/bin/env bash
# The landing gate's face frame budget (m-96fb69dd): the candidate's
# steady-state Retina frame cost relative to main's, measured serially on
# the same instance, instead of an absolute 8 ms that moves with the machine
# and with what else runs. Both test binaries are built first, then run in
# alternating rounds (main, candidate, main, candidate, ...) so drift on
# the instance falls on both sides alike. Each run's figure is its best
# CPU frame of 20 (what load does to a frame only ever adds to it); a side's
# figure is the median of its runs' bests.
#
# Three checks, every landing: main against itself (even rounds against odd
# rounds) stays within the ratio, so the measurement can resolve it; the
# candidate stays within the ratio of main; and the candidate with one extra
# live-spectrum update per frame (STAVE_FRAME_BUDGET_INJECT_REGRESSION)
# exceeds it, so a real regression is visible. Every sample is printed.
#
# The gate runs main's ci/land.yaml, so this comparison is first seen on
# stave-gate-1 only once it is on main. Until its controls have passed
# there, it only reports: the absolute 8 ms check (tests/frame_budget.rs)
# still decides, now run alone, and FACE_BUDGET_ENFORCE=1 makes the ratio
# the pass condition instead.
set -euo pipefail

if [[ ${FACE_BUDGET_ENFORCE:-} != 1 ]]; then
  cargo test --locked --release -p stave-face --test frame_budget \
    --target-dir "${CARGO_TARGET_DIR:-/cache/target/stave/face-budget}/candidate"
  if ! FACE_BUDGET_ENFORCE=1 bash "${BASH_SOURCE[0]}"; then
    echo 'FRAME_BUDGET observe-only: the ratio would have failed this landing (m-96fb69dd)'
  fi
  exit 0
fi

ratio_budget=${FACE_BUDGET_RATIO:-1.15}
rounds=${FACE_BUDGET_ROUNDS:-6}
test_name=steady_state_retina_spectrum_allocates_zero_mask_or_canvas_buffers_and_meets_frame_budget

repo=$(git rev-parse --show-toplevel)
baseline=$(git -C "$repo" rev-parse --verify refs/remotes/origin/main)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/cache/target/stave/face-budget}
# Main's tree, and a target directory for each side: cargo names main's
# and the candidate's artifacts alike, so in one directory it would take
# the one just built for the other, fresh, and run main twice.
baseline_tree="$CARGO_TARGET_DIR/main-tree"
tmp=
cleanup() {
  git -C "$repo" worktree remove --force "$baseline_tree" >/dev/null 2>&1 || true
  rm -rf "$baseline_tree" "$tmp"
  git -C "$repo" worktree prune
}
cleanup
tmp=$(mktemp -d "${TMPDIR:-/tmp}/stave-face-budget.XXXXXX")
trap cleanup EXIT
git -C "$repo" worktree add --quiet --detach "$baseline_tree" "$baseline"

# The test binary of the tree in $1, built in release in target directory $2: compiler output to
# stderr, then the same (now fresh) build again for the binary's path.
build() {
  local -a args=(test --locked --release -p stave-face --test frame_budget --no-run
    --target-dir "$CARGO_TARGET_DIR/$2")
  (cd "$1" && cargo "${args[@]}" >&2 && cargo "${args[@]}" --message-format=json) |
    python3 -c '
import json, sys
exe = [m["executable"] for m in map(json.loads, sys.stdin)
       if m.get("reason") == "compiler-artifact" and m.get("executable")
       and m["target"]["name"] == "frame_budget"]
print(exe[-1])
'
}

# Main's face code under the candidate's harness, so both print the same
# samples and take the same switches; main's own harness if the candidate's
# does not build against main (it uses an API the candidate adds).
cp "$repo/crates/stave-face/tests/frame_budget.rs" \
  "$baseline_tree/crates/stave-face/tests/frame_budget.rs"
if ! main_exe=$(build "$baseline_tree" main); then
  echo "face-budget: the candidate's frame_budget.rs does not build against main; using main's own" >&2
  git -C "$baseline_tree" checkout -- crates/stave-face/tests/frame_budget.rs
  main_exe=$(build "$baseline_tree" main)
fi
candidate_exe=$(build "$repo" candidate)

# One run: its summary line (best and median CPU ms) to the log.
run() {
  local label=$1 exe=$2
  shift 2
  printf '=== %s\n' "$label"
  env STAVE_FRAME_BUDGET_REPORT_ONLY=1 "$@" "$exe" --exact "$test_name" \
    --test-threads=1 --nocapture 2>&1 | tee "$tmp/run.log"
  grep -q 'test result: ok' "$tmp/run.log"
  sed -n "s/.*2x Retina live spectrum: best \([0-9.]*\) ms, median \([0-9.]*\) ms CPU.*/$label \1 \2/p" \
    "$tmp/run.log" >> "$tmp/results"
}

: > "$tmp/results"
for ((round = 0; round < rounds; round++)); do
  run "main-$((round % 2))" "$main_exe"
  run candidate "$candidate_exe"
  run injected-regression "$candidate_exe" STAVE_FRAME_BUDGET_INJECT_REGRESSION=1
done

python3 "$repo/ci/face_budget_verdict.py" "$tmp/results" "$ratio_budget"
