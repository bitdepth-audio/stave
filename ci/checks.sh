#!/usr/bin/env bash
# The landing gate's compile and lint checks, run before an entry is queued
# (m-498ea012): the commit merged onto main as it is now, exactly as the
# gate's `checkout` merges it, then the commands of ci/land.yaml's
# linux-build, linux-clippy, windows-clippy and msrv steps, verbatim
# (scripts/tests/test_checks.py compares them). A branch that compiles on
# its own can still fail merged onto a main that moved (land-69d38d3c:
# `missing field gain_db` in a file main gained after the branch's last
# merge of main), so these run on the merge, never on the branch alone.
#
#   ci/checks.sh [REV]    # REV defaults to HEAD; run from the repository root
#
# Run it before writing land=yes; the work pipeline's `checks` step runs it
# again before anything is queued (ci/work.yaml). The tree must be clean:
# it switches to the merge and back to where it started. CI_TOOLS names the
# tool directory (ci/tools.sh); it defaults to target/ci-tools.
#
# It builds in its own directory, CHECKS_TARGET (default target/checks), so
# a rerun is warm and nothing else reuses its toolchains' output by mistake;
# msrv, on another compiler, builds in CHECKS_TARGET/msrv as the gate's own
# msrv step does. CHECKS_PRUNE=1 deletes the windows-clippy and msrv output
# once each leg is done (the work pipeline's checks step: three toolchains'
# builds of the workspace overran the worker's 16 GiB in work-c153e2b6).
set -euo pipefail

# The gate's argv, after `bash ci/tools.sh run`.
STEPS=(
  "linux-build|cargo build --all-targets --locked --workspace"
  "linux-clippy|cargo clippy --all-targets --no-deps --locked --workspace -- -D warnings"
  "windows-clippy|cargo clippy --target x86_64-pc-windows-msvc --all-targets --no-deps --locked --workspace -- -D warnings"
  "msrv|--rust 1.86.0 cargo check --all-targets --locked --workspace"
)

# The whole script is read before it runs: switching the tree below would
# otherwise change this file under bash.
main() {
  local rev=${1:-HEAD} entry merged step name argv failed=
  export CI_TOOLS=${CI_TOOLS:-$PWD/target/ci-tools}
  local target=${CHECKS_TARGET:-$PWD/target/checks} dir
  if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
    echo "ci/checks.sh: the tree has uncommitted changes; commit them first" >&2
    return 2
  fi
  entry=$(git rev-parse --verify "$rev^{commit}")
  # main as it is now, when the remote answers; the checkout's copy if not.
  git fetch --quiet origin main 2>/dev/null ||
    echo "ci/checks.sh: cannot fetch main; using refs/remotes/origin/main as it is" >&2
  # Back where it started, whatever happens (globals: the trap runs after main).
  if start=$(git symbolic-ref --quiet --short HEAD); then
    trap 'git switch --quiet --force "$start"' EXIT
  else
    start=$(git rev-parse --verify HEAD)
    trap 'git switch --quiet --force --detach "$start"' EXIT
  fi
  git switch --quiet --detach refs/remotes/origin/main
  if ! git -c core.hooksPath=/dev/null -c user.name='bitdepth-audio checks' \
    -c user.email=checks@bitdepth-audio.invalid \
    merge --quiet --ff --no-edit --no-gpg-sign "$entry"; then
    git diff --name-only --diff-filter=U >&2
    git merge --abort 2>/dev/null || true
    printf '%s conflicts with main (%s): merge main into the branch, then run ci/checks.sh again\n' \
      "$entry" "$(git rev-parse --verify refs/remotes/origin/main)" >&2
    return 1
  fi
  merged=$(git rev-parse --verify HEAD)
  printf 'ci/checks.sh: %s onto main %s is %s\n' "$entry" \
    "$(git rev-parse --short refs/remotes/origin/main)" "$merged"
  bash ci/tools.sh install alsa rust rust-msrv
  for step in "${STEPS[@]}"; do
    name=${step%%|*}
    read -ra argv <<<"${step#*|}"
    printf '== %s: %s\n' "$name" "${argv[*]}"
    case $name in
      msrv) dir=$target/msrv ;;
      *) dir=$target ;;
    esac
    SECONDS=0
    CARGO_TARGET_DIR=$dir bash ci/tools.sh run "${argv[@]}" || failed="$failed $name"
    # What each leg costs a worker, in time and disk (the lead asked for both).
    printf '== %s: %ss; checks %s, tools %s\n' "$name" "$SECONDS" \
      "$(du -sh "$target" 2>/dev/null | cut -f1)" \
      "$(du -sh "$CI_TOOLS" 2>/dev/null | cut -f1)"
    if [[ ${CHECKS_PRUNE:-} == 1 ]]; then
      case $name in
        windows-clippy) rm -rf "$target/x86_64-pc-windows-msvc" ;;
        msrv) rm -rf "$target/msrv" ;;
      esac
    fi
  done
  if [[ -n "$failed" ]]; then
    printf 'ci/checks.sh: %s merged onto main fails the gate at:%s\n' "$entry" "$failed" >&2
    return 1
  fi
  printf 'ci/checks.sh: %s passes linux-build, linux-clippy, windows-clippy and msrv merged onto main\n' "$entry"
}

main "$@"
