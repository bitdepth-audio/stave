#!/usr/bin/env bash
# Tilt (examples/tilt) built before the tests that host it, as nextest's
# setup script `build-tilt` (.config/nextest.toml): Bloom's headless tests
# install it through crates/bitdepth-editor/tests/support/tilt.rs, which
# otherwise builds it cold inside the first test's 120 s budget (90 s when
# it passed; TIMEOUT under the gate's load, land-85979d98, land-bc1ac761).
#
# It builds with the test's own arguments into the test's directory,
# <target>/tmp/tilt (CARGO_TARGET_TMPDIR/tilt), and names that directory
# to the tests in STAVE_TILT_TARGET_DIR through $NEXTEST_ENV, so the test's
# cargo finds Tilt up to date. Run alone, it only builds.
set -euo pipefail
cargo="${CARGO:-cargo}"
cd "$(dirname "$0")/.."
target="$("$cargo" metadata --no-deps --offline --format-version 1 |
  python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
dir="$target/tmp/tilt"
"$cargo" build --locked --offline --lib -p stave-tilt-vst3 --target-dir "$dir"
if [[ -n "${NEXTEST_ENV:-}" ]]; then
  echo "STAVE_TILT_TARGET_DIR=$dir" >> "$NEXTEST_ENV"
fi
