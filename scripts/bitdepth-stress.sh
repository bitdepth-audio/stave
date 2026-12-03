#!/usr/bin/env bash
# Bitdepth engine stress test on the real audio device: N armed tracks
# recording the live input at once (record tap → strip plugin → meter →
# master), optionally with playback tracks, across buffer sizes and
# executor modes. One line per run; see crates/bitdepth-engine/examples/stress.
#
#   scripts/bitdepth-stress.sh                       # 100 tracks, 64 and 32 frames, all modes, 20 s each
#   TRACKS=200 PLAY=50 STAGES=8 DURATION=60 scripts/bitdepth-stress.sh
#   FRAMES="32" MODES="spin-yield park" WORKERS=4 scripts/bitdepth-stress.sh
#
# Output is silent (monitor gain 0); recordings go to $OUT (default a temp dir, cleared per run).
set -euo pipefail
cd "$(dirname "$0")/.."

TRACKS=${TRACKS:-100}
PLAY=${PLAY:-0}
STAGES=${STAGES:-4}
SECONDS_EACH=${DURATION:-20}
FRAMES=${FRAMES:-"64 32"}
MODES=${MODES:-"serial spin spin-yield hybrid park"}
WORKERS=${WORKERS:-4}
OUT=${OUT:-"${TMPDIR:-/tmp}/bitdepth-stress"}

cargo build --release -q -p bitdepth-engine --example stress
BIN=target/release/examples/stress

echo "load: $(uptime | sed 's/.*load averages*: //')  tracks=$TRACKS play=$PLAY stages=$STAGES seconds=$SECONDS_EACH workers=$WORKERS"
for frames in $FRAMES; do
  for mode in $MODES; do
    rm -rf "$OUT"
    "$BIN" --tracks "$TRACKS" --play "$PLAY" --stages "$STAGES" --frames "$frames" \
      --seconds "$SECONDS_EACH" --mode "$mode" --workers "$WORKERS" --out "$OUT"
  done
done
rm -rf "$OUT"
