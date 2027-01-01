#!/usr/bin/env bash
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
baseline=$(git -C "$repo" rev-parse --verify refs/remotes/origin/main)
candidate=$(git -C "$repo" rev-parse --verify HEAD)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/stave-face-budget.XXXXXX")
baseline_tree="$tmp/main"
trap 'git -C "$repo" worktree remove --force "$baseline_tree" >/dev/null 2>&1 || true; rm -rf "$tmp"' EXIT
git -C "$repo" worktree add --quiet --detach "$baseline_tree" "$baseline"
# Use the candidate's report-only harness around the main render code so the
# baseline prints the same samples and supports the same regression control.
cp "$repo/crates/stave-face/tests/frame_budget.rs" \
  "$baseline_tree/crates/stave-face/tests/frame_budget.rs"

target=${CARGO_TARGET_DIR:-/cache/target/stave/face-budget}
run_case() {
  local name=$1 tree=$2 regression=${3:-0} log="$tmp/$1.log"
  local -a regression_env=()
  if [[ $regression == 1 ]]; then
    regression_env=(STAVE_FRAME_BUDGET_INJECT_REGRESSION=1)
  fi
  printf '\n=== frame-budget %s (%s) ===\n' "$name" "$(git -C "$tree" rev-parse --short HEAD)"
  (
    cd "$tree"
    env CARGO_TARGET_DIR="$target" STAVE_FRAME_BUDGET_REPORT_ONLY=1 \
      "${regression_env[@]}" \
      cargo test --locked --release -p stave-face --test frame_budget \
        -- --test-threads=1 --nocapture
  ) 2>&1 | tee "$log"
  python3 - "$log" <<'PY'
import re
import sys

text = open(sys.argv[1], encoding="utf-8").read()
matches = re.findall(r"2x Retina live spectrum: best [0-9.]+ ms, median ([0-9.]+) ms CPU", text)
if len(matches) != 1:
    raise SystemExit(f"expected one frame-budget median, found {len(matches)}")
print(f"FRAME_BUDGET_MEDIAN_MS={matches[0]}")
PY
}

main_a=$(run_case main-a "$baseline_tree" 0 | tee "$tmp/main-a.out" | sed -n 's/^FRAME_BUDGET_MEDIAN_MS=//p')
main_b=$(run_case main-b "$baseline_tree" 0 | tee "$tmp/main-b.out" | sed -n 's/^FRAME_BUDGET_MEDIAN_MS=//p')
current=$(run_case candidate "$repo" 0 | tee "$tmp/candidate.out" | sed -n 's/^FRAME_BUDGET_MEDIAN_MS=//p')
regressed=$(run_case injected-regression "$repo" 1 | tee "$tmp/injected-regression.out" | sed -n 's/^FRAME_BUDGET_MEDIAN_MS=//p')

for name in main-a main-b candidate injected-regression; do
  printf '\n=== preserved samples: %s ===\n' "$name"
  grep -E '^FRAME_BUDGET_(CPU|WALL)_SAMPLES_MS=' "$tmp/$name.log"
done

python3 - "$main_a" "$main_b" "$current" "$regressed" <<'PY'
import sys

main_a, main_b, candidate, regressed = map(float, sys.argv[1:])
main = (main_a + main_b) / 2
repeatability = max(main_a, main_b) / min(main_a, main_b)
candidate_ratio = candidate / main
regression_ratio = regressed / candidate
print(f"FRAME_BUDGET main/main medians={main_a:.2f},{main_b:.2f} ms repeatability_ratio={repeatability:.3f}")
print(f"FRAME_BUDGET candidate median={candidate:.2f} ms main_median={main:.2f} ms comparison_ratio={candidate_ratio:.3f}")
print(f"FRAME_BUDGET injected-render-regression median={regressed:.2f} ms candidate_median={candidate:.2f} ms comparison_ratio={regression_ratio:.3f}")
if repeatability > 1.20:
    raise SystemExit("main/main timing is too noisy for a 1.20 ratio budget")
if candidate_ratio > 1.20:
    raise SystemExit("candidate exceeded the 1.20 main-relative frame budget")
if regression_ratio <= 1.20:
    raise SystemExit("the injected extra live-spectrum render did not exceed the 1.20 ratio budget")
PY
